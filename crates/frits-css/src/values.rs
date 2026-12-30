//! Value parsing: the `<color>`, `<length>` and keyword grammars of CSS.
//!
//! Declaration values stay raw text until the cascade needs them (see
//! [`crate::cascade`]): `var()` substitution is element-scoped, so folding a
//! value while parsing a sheet would break inherited custom properties. What
//! lives here are therefore pure functions that turn one raw token into the
//! typed counterpart in [`frits_core::style`], plus the parenthesis-aware
//! splitters every shorthand parser is built from.

use frits_core::color::Color;
use frits_core::style::{Intrinsic, Length};

// ------------------------------------------------------------- splitting

/// Split on `sep`, ignoring separators nested in `(...)` or quotes.
///
/// `rgba(0, 0, 0, .5), red` yields two parts, not five.
pub fn split_top(s: &str, sep: char) -> Vec<&str> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let (mut depth, mut quote, mut start) = (0usize, None, 0usize);
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                b'"' | b'\'' => quote = Some(c),
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                _ if depth == 0 && c as char == sep => {
                    push_part(&mut out, &s[start..i]);
                    start = i + 1;
                }
                _ => {}
            },
        }
        i += 1;
    }
    push_part(&mut out, &s[start..]);
    out
}

fn push_part<'a>(out: &mut Vec<&'a str>, part: &'a str) {
    let p = part.trim();
    if !p.is_empty() {
        out.push(p);
    }
}

/// Split on whitespace at parenthesis depth zero — the shape of most
/// shorthands (`margin: 0 auto`, `border: 1px solid red`).
pub fn split_ws(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let (mut depth, mut quote, mut start) = (0usize, None, None::<usize>);
    for i in 0..b.len() {
        let c = b[i];
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                    // A string is self-delimiting: minified CSS commonly writes
                    // `"a""b"` with no whitespace between two rows. End the
                    // first token here so the next quote starts a new one.
                    if depth == 0 && matches!(b.get(i + 1).copied(), Some(b'"' | b'\'')) {
                        if let Some(st) = start.take() {
                            push_part(&mut out, &s[st..=i]);
                        }
                    }
                }
            }
            None => match c {
                b'"' | b'\'' => {
                    quote = Some(c);
                    start = Some(start.unwrap_or(i));
                }
                b'(' => {
                    depth += 1;
                    start = Some(start.unwrap_or(i));
                }
                b')' => {
                    depth = depth.saturating_sub(1);
                    start = Some(start.unwrap_or(i));
                }
                _ if depth == 0 && (c as char).is_ascii_whitespace() => {
                    if let Some(st) = start.take() {
                        push_part(&mut out, &s[st..i]);
                    }
                }
                _ => start = Some(start.unwrap_or(i)),
            },
        }
    }
    if let Some(st) = start {
        push_part(&mut out, &s[st..]);
    }
    out
}

/// Drop one layer of matching quotes.
pub fn unquote(s: &str) -> String {
    let t = s.trim();
    let b = t.as_bytes();
    if b.len() >= 2 && (b[0] == b'"' || b[0] == b'\'') && b[b.len() - 1] == b[0] {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

/// `Some(inner)` when `s` is exactly `name(inner)`; CSS function names are
/// ASCII case-insensitive, so the head is compared that way.
pub fn strip_func<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let t = s.trim();
    let open = t.find('(')?;
    if !t.ends_with(')') {
        return None;
    }
    if !t[..open].eq_ignore_ascii_case(name) {
        return None;
    }
    Some(t[open + 1..t.len() - 1].trim())
}

// ------------------------------------------------------------- numbers

pub fn parse_float(s: &str) -> Option<f32> {
    s.trim().parse::<f32>().ok()
}

pub fn parse_int(s: &str) -> Option<i32> {
    s.trim().parse::<i32>().ok()
}

/// `50%` -> `0.5`, `0.5` -> `0.5`. Alpha, opacity and the percentages that
/// [`frits_core::style`] stores as fractions all come through here.
pub fn parse_fraction(s: &str) -> Option<f32> {
    let t = s.trim();
    if let Some(p) = t.strip_suffix('%') {
        return parse_float(p).map(|v| v / 100.0);
    }
    parse_float(t)
}

/// Split a leading `<number>` off a token: `"12.5px"` -> `(12.5, "px")`.
pub fn split_number(s: &str) -> Option<(f32, &str)> {
    let t = s.trim();
    let b = t.as_bytes();
    let mut i = 0usize;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let mut digits = false;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
        digits = true;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
            digits = true;
        }
    }
    if !digits {
        return None;
    }
    t[..i].parse::<f32>().ok().map(|v| (v, &t[i..]))
}

/// Look `s` up in a `(keyword, value)` table. Keys are stored lowercase and so
/// is the input: CSS keywords are ASCII case-insensitive and the caller has
/// already lowercased.
pub fn kw<T: Copy>(s: &str, table: &[(&str, T)]) -> Option<T> {
    table.iter().find(|(k, _)| *k == s).map(|(_, v)| *v)
}

// ------------------------------------------------------------- lengths

/// Absolute units only: what `1pt`, `2in`, `3cm` mean in CSS pixels.
pub fn abs_px(num: f32, unit: &str) -> Option<f32> {
    Some(match unit {
        "px" => num,
        "pt" => num * 96.0 / 72.0,
        "pc" => num * 16.0,
        "in" => num * 96.0,
        "cm" => num * 96.0 / 2.54,
        "mm" => num * 96.0 / 25.4,
        "q" => num * 96.0 / 25.4 / 4.0,
        _ => return None,
    })
}

/// What the relative terms of a `calc()` fold against. `rem` needs the root's font and the viewport
/// units a viewport; where those are not known yet the terms stay unresolved instead of being guessed
/// at. An `em` is not among them: it belongs to the element the declaration lands on, whose own font
/// the cascade has often not settled yet, so it travels to layout as a term of its own.
#[derive(Clone, Copy, Debug)]
pub struct LengthRef {
    pub rem_px: f32,
    pub vw: f32,
    pub vh: f32,
}

impl Default for LengthRef {
    /// The CSS initial font size, no viewport — the shape used while parsing a
    /// sheet, where neither the element nor the window is known.
    fn default() -> Self {
        LengthRef {
            rem_px: 16.0,
            vw: 0.0,
            vh: 0.0,
        }
    }
}

/// A `calc()` result: CSS adds like terms, so a sum is one coefficient per unit
/// kind rather than an expression tree.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Calc {
    pub px: f32,
    pub percent: f32,
    pub em: f32,
    pub rem: f32,
    pub vw: f32,
    pub vh: f32,
    pub vmin: f32,
    pub vmax: f32,
}

impl Calc {
    fn add(&mut self, o: &Calc, sign: f32) {
        self.px += o.px * sign;
        self.percent += o.percent * sign;
        self.em += o.em * sign;
        self.rem += o.rem * sign;
        self.vw += o.vw * sign;
        self.vh += o.vh * sign;
        self.vmin += o.vmin * sign;
        self.vmax += o.vmax * sign;
    }

    fn scaled(mut self, f: f32) -> Calc {
        self.px *= f;
        self.percent *= f;
        self.em *= f;
        self.rem *= f;
        self.vw *= f;
        self.vh *= f;
        self.vmin *= f;
        self.vmax *= f;
        self
    }

    /// Fold into the [`Length`] the style struct can hold.
    ///
    /// `rem` becomes pixels and the viewport terms follow it where a viewport is known (both
    /// references are settled at cascade time); an `em` is kept as a term — alone it keeps its unit,
    /// with anything else it stays a [`Length::Calc`] — so layout can measure it against the font of
    /// the element the value lands on, and the percentage likewise stays a share for the containing
    /// block to settle.
    pub fn into_length(self, r: &LengthRef) -> Length {
        let mut px = self.px + self.rem * r.rem_px;
        let kinds = [
            (self.vw != 0.0),
            (self.vh != 0.0),
            (self.vmin != 0.0),
            (self.vmax != 0.0),
        ]
        .iter()
        .filter(|k| **k)
        .count();
        if kinds == 1 && px == 0.0 && self.percent == 0.0 && self.em == 0.0 {
            if self.vw != 0.0 {
                return Length::Vw(self.vw);
            }
            if self.vh != 0.0 {
                return Length::Vh(self.vh);
            }
            if self.vmin != 0.0 {
                return Length::Vmin(self.vmin);
            }
            return Length::Vmax(self.vmax);
        }
        if kinds > 0 {
            // Fold viewport units against a known viewport; with no viewport the
            // term is dropped rather than guessed at.
            px += self.vw * r.vw / 100.0
                + self.vh * r.vh / 100.0
                + self.vmin * r.vw.min(r.vh) / 100.0
                + self.vmax * r.vw.max(r.vh) / 100.0;
        }
        if self.em != 0.0 {
            // An `em` waits for the font of the element the value lands on. The cascade applies one
            // declaration at a time, so a `font-size` written beside this sum may not have landed when
            // the sum is applied, and the term is measured by the font the element ends up wearing.
            // Alone it arrives as the same [`Length::Em`] a plain `2em` does; with anything else it
            // stays the sum it was written as, each term keeping its own reference.
            if px == 0.0 && self.percent == 0.0 {
                return Length::Em(self.em);
            }
            return Length::Calc {
                px,
                em: self.em,
                percent: self.percent,
            };
        }
        if self.percent != 0.0 {
            return if px == 0.0 {
                Length::Percent(self.percent)
            } else {
                Length::Calc {
                    px,
                    em: 0.0,
                    percent: self.percent,
                }
            };
        }
        if px == 0.0 {
            Length::Zero
        } else {
            Length::Px(px)
        }
    }
}

/// One `<length-percentage>`, `auto` or intrinsic keyword as a [`Length`],
/// folded against `r`.
///
/// `None` means "not a length at all"; `Some(Length::Auto)` is the `auto`
/// keyword, so callers can tell the two apart.
pub fn parse_length_at(s: &str, r: &LengthRef) -> Option<Length> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    match lower.as_str() {
        "auto" => return Some(Length::Auto),
        "0" => return Some(Length::Zero),
        "min-content" => return Some(Length::Intrinsic(Intrinsic::MinContent)),
        "max-content" => return Some(Length::Intrinsic(Intrinsic::MaxContent)),
        "fit-content" | "stretch" | "fill" => {
            return Some(Length::Intrinsic(Intrinsic::FitContent))
        }
        _ => {}
    }
    if let Some(inner) = strip_func(&lower, "calc") {
        return parse_calc(inner).map(|c| c.into_length(r));
    }
    if let Some(inner) = strip_func(&lower, "min") {
        return eval_minmax(inner, true, r);
    }
    if let Some(inner) = strip_func(&lower, "max") {
        return eval_minmax(inner, false, r);
    }
    // `clamp()`, `var()` and friends are substituted before this runs; anything
    // still function-shaped here cannot be resolved.
    if lower.contains('(') {
        return None;
    }
    let (num, unit) = split_number(t)?;
    if unit.trim().is_empty() && num == 0.0 {
        return Some(Length::Zero);
    }
    let u = unit.trim().to_ascii_lowercase();
    Some(match u.as_str() {
        // A unitless non-zero number is not a length (`line-height: 1.5` is a
        // number, `width: 1.5` is invalid).
        "" => return None,
        "px" => Length::Px(num),
        "%" => Length::Percent(num / 100.0),
        "em" => Length::Em(num),
        "rem" => Length::Rem(num),
        "ex" => Length::Ex(num),
        "ch" => Length::Ch(num),
        "vw" => Length::Vw(num),
        "vh" => Length::Vh(num),
        "vmin" => Length::Vmin(num),
        "vmax" => Length::Vmax(num),
        other => Length::Px(abs_px(num, other)?),
    })
}

/// The sheet-parsing default: font-relative terms folded at the initial font
/// size, viewport terms left unresolved.
pub fn parse_length(s: &str) -> Option<Length> {
    parse_length_at(s, &LengthRef::default())
}

/// `min(a, b, …)` / `max(a, b, …)` over absolute lengths only; a percentage or
/// viewport argument leaves the whole value unresolvable, which is where the
/// spec's used-value rules end up too.
fn eval_minmax(inner: &str, want_min: bool, r: &LengthRef) -> Option<Length> {
    let mut acc: Option<f32> = None;
    for p in split_top(inner, ',') {
        let v = parse_length_at(p, r)?.px()?;
        acc = Some(match acc {
            None => v,
            Some(c) if want_min => c.min(v),
            Some(c) => c.max(v),
        });
    }
    acc.map(Length::Px)
}

/// `calc()` over `+`, `-`, `*`, `/` and parentheses, evaluated to a [`Calc`].
pub fn parse_calc(inner: &str) -> Option<Calc> {
    let mut p = CalcParser {
        c: inner.chars().collect(),
        i: 0,
    };
    let c = p.expr()?;
    // A prefix that leaves characters behind is no `calc()`: a product whose
    // right-hand side the parser could not take whole used to end the sum
    // here and hand the remainder on unread, which is how `calc((2 - 1) *
    // 1rem + …)` came out as `1px`. Trailing characters are a refusal now,
    // so a shape this parser cannot hold fails at the declaration rather
    // than as a quiet wrong figure.
    p.ws();
    if p.i < p.c.len() {
        return None;
    }
    Some(c)
}

struct CalcParser {
    c: Vec<char>,
    i: usize,
}

impl CalcParser {
    fn ws(&mut self) {
        while self.i < self.c.len() && self.c[self.i].is_whitespace() {
            self.i += 1;
        }
    }

    fn peek(&self) -> Option<char> {
        self.c.get(self.i).copied()
    }

    fn expr(&mut self) -> Option<Calc> {
        let mut acc = self.term()?;
        loop {
            self.ws();
            match self.peek() {
                Some('+') => {
                    self.i += 1;
                    let t = self.term()?;
                    acc.add(&t, 1.0);
                }
                Some('-') => {
                    self.i += 1;
                    let t = self.term()?;
                    acc.add(&t, -1.0);
                }
                _ => return Some(acc),
            }
        }
    }

    fn term(&mut self) -> Option<Calc> {
        let mut lhs = self.factor()?;
        self.ws();
        if matches!(self.peek(), Some('*') | Some('/')) {
            let div = self.peek() == Some('/');
            self.i += 1;
            self.ws();
            if self.bare_number_ahead() {
                // §13.2: one side of a product is a `<number>`, and here it is
                // the right one — a scale on everything the left carries.
                let n = self.number()?;
                if div {
                    if n == 0.0 {
                        return None;
                    }
                    lhs = lhs.scaled(1.0 / n);
                } else {
                    lhs = lhs.scaled(n);
                }
            } else {
                // The number is the left side then: §13.2 admits `<number> *
                // <length-percentage>` and nothing that multiplies a length by
                // a length, so the right side is taken whole and scaled by the
                // figure the left carries. A quotient over a non-number is no
                // quotient at all and is refused.
                if div {
                    return None;
                }
                let rhs = self.factor()?;
                let n = number_only(&lhs)?;
                lhs = rhs.scaled(n);
            }
        }
        Some(lhs)
    }

    fn factor(&mut self) -> Option<Calc> {
        self.ws();
        if self.peek() == Some('(') {
            self.i += 1;
            let inner = self.expr()?;
            self.ws();
            if self.peek() == Some(')') {
                self.i += 1;
            } else {
                return None;
            }
            return Some(inner);
        }
        // A term may open with its own sign: `calc(-1 * 2px)` opens with the
        // figure a product scales, and the scan below stops at `+`/`-` because
        // elsewhere those are the operators `expr` reads. Here the sign is
        // unary, so it joins the token once; a sign with no figure after it
        // is still no term.
        let sign = match self.peek() {
            Some('+') | Some('-') => {
                let ch = self.c[self.i];
                self.i += 1;
                ch
            }
            _ => '\0',
        };
        let start = self.i;
        while self.i < self.c.len()
            && !self.c[self.i].is_whitespace()
            && !matches!(self.c[self.i], '+' | '-' | '*' | '/' | ')' | ',')
        {
            self.i += 1;
        }
        if self.i == start {
            return None;
        }
        let mut tok = String::new();
        if sign != '\0' {
            tok.push(sign);
        }
        tok.extend(self.c[start..self.i].iter());
        parse_term(&tok)
    }

    fn number(&mut self) -> Option<f32> {
        let start = self.i;
        while self.i < self.c.len()
            && (self.c[self.i].is_ascii_digit() || matches!(self.c[self.i], '.' | '-' | '+'))
        {
            self.i += 1;
        }
        self.c[start..self.i]
            .iter()
            .collect::<String>()
            .parse::<f32>()
            .ok()
    }

    /// Is a bare `<number>` the next token — digits ended by something that is
    /// no unit letter? `2` and `2px` differ here by what follows the digits:
    /// the unit belongs to the token, and a token wearing a unit is a length,
    /// not the number §13.2 asks a product for.
    fn bare_number_ahead(&self) -> bool {
        let mut i = self.i;
        while i < self.c.len()
            && (self.c[i].is_ascii_digit() || matches!(self.c[i], '.' | '-' | '+'))
        {
            i += 1;
        }
        if i == self.i {
            return false;
        }
        !matches!(self.c.get(i), Some(ch) if ch.is_alphabetic() || *ch == '%')
    }
}

/// The scalar a product's number side carries: a figure with no unit kind
/// beside it. A bare number and a pixel length are one figure in this engine's
/// fold, so `2` and `2px` are indistinguishable here and a product reads its
/// scalar from whichever side carries no other unit.
fn number_only(c: &Calc) -> Option<f32> {
    if c.percent == 0.0
        && c.em == 0.0
        && c.rem == 0.0
        && c.vw == 0.0
        && c.vh == 0.0
        && c.vmin == 0.0
        && c.vmax == 0.0
    {
        Some(c.px)
    } else {
        None
    }
}

/// One `calc()` term with no operator in front of it.
fn parse_term(t: &str) -> Option<Calc> {
    if let Some(inner) = strip_func(t, "calc") {
        return parse_calc(inner);
    }
    let (num, unit) = split_number(t)?;
    let mut c = Calc::default();
    match unit.trim().to_ascii_lowercase().as_str() {
        "" | "px" => c.px = num,
        "%" => c.percent = num / 100.0,
        "em" => c.em = num,
        "rem" => c.rem = num,
        "vw" => c.vw = num,
        "vh" => c.vh = num,
        "vmin" => c.vmin = num,
        "vmax" => c.vmax = num,
        other => c.px = abs_px(num, other)?,
    }
    Some(c)
}

/// An `<angle>` in degrees (`45deg`, `0.25turn`, `1grad`).
pub fn parse_angle(s: &str) -> Option<f32> {
    let (n, unit) = split_number(s)?;
    Some(match unit.trim().to_ascii_lowercase().as_str() {
        "" | "deg" => n,
        "grad" => n * 360.0 / 400.0,
        "rad" => n.to_degrees(),
        "turn" => n * 360.0,
        _ => return None,
    })
}

/// The target of `url(…)`, quotes stripped.
pub fn parse_url(s: &str) -> Option<String> {
    let inner = strip_func(s, "url")?;
    Some(unquote(inner))
}

// ------------------------------------------------------------- colours

/// A `<color>`: `#hex`, `rgb()`/`rgba()`, `hsl()`/`hsla()`, a named colour from
/// [`frits_core::color::NAMED`], or `currentColor`.
///
/// `current` is the element's own `color` — `currentColor` resolves to it, and
/// `None` (the root, before anything is set) means the initial black.
pub fn parse_color(s: &str, current: Option<Color>) -> Option<Color> {
    let t = s.trim().to_ascii_lowercase();
    if t.is_empty() {
        return None;
    }
    if t == "currentcolor" {
        return Some(current.unwrap_or(Color::BLACK));
    }
    if let Some(c) = frits_core::color::from_name(&t) {
        return Some(c);
    }
    if let Some(hex) = t.strip_prefix('#') {
        return parse_hex(hex);
    }
    if let Some(inner) = strip_func(&t, "rgb").or_else(|| strip_func(&t, "rgba")) {
        return parse_rgb_like(inner);
    }
    if let Some(inner) = strip_func(&t, "hsl").or_else(|| strip_func(&t, "hsla")) {
        return parse_hsl(inner);
    }
    // `hwb()`, `lab()`, `oklch()`, `color-mix()` are not supported, so the
    // declaration is dropped — which is what a non-supporting engine must do.
    None
}

fn hex_nibble(c: u8) -> Option<u32> {
    match c {
        b'0'..=b'9' => Some((c - b'0') as u32),
        b'a'..=b'f' => Some((c - b'a' + 10) as u32),
        _ => None,
    }
}

/// `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa` — the shorthand forms repeat their
/// nibbles, so `#fff` is white and not near-black.
fn parse_hex(h: &str) -> Option<Color> {
    let mut nib: Vec<u32> = Vec::with_capacity(8);
    for &c in h.as_bytes() {
        nib.push(hex_nibble(c)?);
    }
    // Short forms repeat each nibble: `#fff` is white, not near-black.
    let short = |i: usize| -> u8 { ((nib[i] << 4) | nib[i]) as u8 };
    let long = |i: usize| -> u8 { ((nib[i * 2] << 4) | nib[i * 2 + 1]) as u8 };
    Some(match nib.len() {
        3 => Color::rgb(short(0), short(1), short(2)),
        4 => Color::rgba(short(0), short(1), short(2), short(3)),
        6 => Color::rgb(long(0), long(1), long(2)),
        8 => Color::rgba(long(0), long(1), long(2), long(3)),
        _ => return None,
    })
}

/// One channel, written as `0..=255`, as a percentage of `max`, or `none`.
fn channel(s: &str, max: f32) -> Option<f32> {
    let t = s.trim();
    if t == "none" {
        return Some(0.0);
    }
    if let Some(p) = t.strip_suffix('%') {
        return Some(parse_float(p)? * max / 100.0);
    }
    parse_float(t)
}

/// An alpha component: `0..1` or a percentage.
fn alpha(s: &str) -> Option<u8> {
    let v = parse_fraction(s.trim())?;
    Some((v.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// `rgb(1 2 3 / .5)` and `rgba(1, 2, 3, 0.5)` — both syntaxes, both channel
/// forms, because both are all over the live web.
fn parse_rgb_like(inner: &str) -> Option<Color> {
    let (body, explicit) = match inner.split_once('/') {
        Some((b, a)) => (b, Some(a.trim().to_string())),
        None => (inner, None),
    };
    let parts = if body.contains(',') {
        split_top(body, ',')
    } else {
        split_ws(body)
    };
    if parts.len() < 3 {
        return None;
    }
    let q = |v: f32| v.clamp(0.0, 255.0).round() as u8;
    let r = q(channel(parts[0], 255.0)?);
    let g = q(channel(parts[1], 255.0)?);
    let b = q(channel(parts[2], 255.0)?);
    let a = match explicit.or_else(|| parts.get(3).map(|s| s.to_string())) {
        Some(v) => alpha(&v)?,
        None => 255,
    };
    Some(Color::rgba(r, g, b, a))
}

fn parse_hsl(inner: &str) -> Option<Color> {
    let (body, explicit) = match inner.split_once('/') {
        Some((b, a)) => (b, Some(a.trim().to_string())),
        None => (inner, None),
    };
    let parts = if body.contains(',') {
        split_top(body, ',')
    } else {
        split_ws(body)
    };
    if parts.len() < 3 {
        return None;
    }
    let h = parse_angle(parts[0]).unwrap_or_else(|| parse_float(parts[0]).unwrap_or(0.0));
    let h = h.rem_euclid(360.0);
    let s = channel(parts[1], 100.0)?.clamp(0.0, 100.0) / 100.0;
    let l = channel(parts[2], 100.0)?.clamp(0.0, 100.0) / 100.0;
    let a = match explicit.or_else(|| parts.get(3).map(|s| s.to_string())) {
        Some(v) => alpha(&v)?,
        None => 255,
    };
    let (r, g, b) = hsl_rgb(h, s, l);
    Some(Color::rgba(r, g, b, a))
}

/// HSL (saturation and lightness in 0..1) to 8-bit RGB.
fn hsl_rgb(h: f32, s: f32, l: f32) -> (u8, u8, u8) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (h / 60.0).floor() as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let q = |v: f32| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    (q(r), q(g), q(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitters_respect_parens() {
        assert_eq!(
            split_top("rgba(0, 0, 0, .5), red", ','),
            vec!["rgba(0, 0, 0, .5)", "red"]
        );
        assert_eq!(
            split_ws("1px solid rgb(1, 2, 3)"),
            vec!["1px", "solid", "rgb(1, 2, 3)"]
        );
        assert_eq!(split_ws("url(a b. png)"), vec!["url(a b. png)"]);
        assert_eq!(
            split_ws("\"head head\"\"nav main\""),
            vec!["\"head head\"", "\"nav main\""],
            "adjacent strings are separate tokens without whitespace"
        );
        assert_eq!(unquote("\"Helvetica Neue\""), "Helvetica Neue");
    }

    #[test]
    fn length_units() {
        assert_eq!(parse_length("12px"), Some(Length::Px(12.0)));
        assert_eq!(parse_length("50%"), Some(Length::Percent(0.5)));
        assert_eq!(parse_length("2em"), Some(Length::Em(2.0)));
        assert_eq!(parse_length("auto"), Some(Length::Auto));
        assert_eq!(parse_length("0"), Some(Length::Zero));
        assert_eq!(
            parse_length("max-content"),
            Some(Length::Intrinsic(Intrinsic::MaxContent))
        );
        assert_eq!(parse_length("1in"), Some(Length::Px(96.0)));
        assert_eq!(parse_length("-4px"), Some(Length::Px(-4.0)));
        assert_eq!(parse_length("solid"), None);
    }

    #[test]
    fn a_product_may_open_with_its_sign() {
        assert_eq!(
            parse_length("calc(-1 * 48px)"),
            Some(Length::Px(-48.0)),
            "the shape `translateY(calc(-1 * var(…)))` wears: the figure comes first and the \
             product scales it, so the sign belongs to the term"
        );
        assert_eq!(
            parse_length("calc(-1 * 2px + 5px)"),
            Some(Length::Px(3.0)),
            "the negated product is a term of the sum like any other"
        );
        assert_eq!(
            parse_length("calc(-)"),
            None,
            "a sign with no figure after it is no term"
        );
    }

    #[test]
    fn calc_folds_like_terms() {
        assert_eq!(
            parse_length_at("calc(100% - 2em)", &LengthRef::default()),
            Some(Length::Calc {
                px: 0.0,
                em: -2.0,
                percent: 1.0
            }),
            "the `em` of a sum keeps its own reference, which is the font the element ends up \
             wearing and which the cascade has often not settled when the sum is applied"
        );
        assert_eq!(
            parse_length("calc(2em)"),
            Some(Length::Em(2.0)),
            "an `em` alone arrives as the same length a plain `2em` does"
        );
        assert_eq!(
            parse_length("calc(2em + 4px)"),
            Some(Length::Calc {
                px: 4.0,
                em: 2.0,
                percent: 0.0
            }),
            "pixels joined to an `em` is a sum of two terms, not one folded figure"
        );
        assert_eq!(parse_length("calc(10px + 4px)"), Some(Length::Px(14.0)));
        assert_eq!(parse_length("calc(2 * 8px)"), Some(Length::Px(16.0)));
        assert_eq!(parse_length("100vh"), Some(Length::Vh(100.0)));
        let vp = LengthRef {
            vw: 1000.0,
            vh: 800.0,
            ..Default::default()
        };
        assert_eq!(
            parse_length_at("calc(10px + 50vh)", &vp),
            Some(Length::Px(410.0))
        );
        assert_eq!(
            parse_length_at("calc(2em + 50vh)", &vp),
            Some(Length::Calc {
                px: 400.0,
                em: 2.0,
                percent: 0.0
            }),
            "the viewport term folds against a viewport that is known while the `em` waits"
        );
        assert_eq!(parse_length("min(10px, 20px)"), Some(Length::Px(10.0)));
        assert_eq!(parse_length("max(10px, 20px)"), Some(Length::Px(20.0)));
    }

    #[test]
    fn calc_products_take_their_operators_whole() {
        let vp = LengthRef {
            rem_px: 16.0,
            ..Default::default()
        };
        assert_eq!(
            parse_length_at("calc((2 - 1) * 1rem + (2 * 344px))", &vp),
            Some(Length::Px(704.0)),
            "the shape tweakers' page grid sizes its content column with: a parenthesised \
             number times a length, plus a number times a length — the right-hand side of \
             each product taken whole, or the sum ends at the first unit it cannot scale"
        );
        assert_eq!(
            parse_length_at("calc(1rem * 2 + 8px)", &vp),
            Some(Length::Px(40.0)),
            "the number on the right scales the length on the left"
        );
        assert_eq!(
            parse_length_at("calc(2 * 50%)", &vp),
            Some(Length::Percent(1.0)),
            "a percentage is a product's length side too"
        );
        assert_eq!(
            parse_length("calc(10px / 2px)"),
            None,
            "a length over a length is no quotient, §13.2"
        );
        assert_eq!(
            parse_length("calc(1px 2px)"),
            None,
            "a sum that leaves characters behind is no calc: the prefix it stopped at is \
             how a wrong figure used to reach the box tree"
        );
        assert_eq!(
            parse_length("calc((1px + 2px)"),
            None,
            "an unclosed parenthesis is no factor"
        );
    }

    #[test]
    fn colours_every_syntax() {
        assert_eq!(parse_color("#fff", None), Some(Color::rgb(255, 255, 255)));
        assert_eq!(
            parse_color("#FF000080", None),
            Some(Color::rgba(255, 0, 0, 128))
        );
        assert_eq!(parse_color("rgb(1 2 3)", None), Some(Color::rgb(1, 2, 3)));
        assert_eq!(
            parse_color("rgba(0,0,0,.5)", None),
            Some(Color::rgba(0, 0, 0, 128))
        );
        assert_eq!(
            parse_color("hsl(0, 100%, 50%)", None),
            Some(Color::rgb(255, 0, 0))
        );
        assert_eq!(
            parse_color("hsl(120 100% 50% / 1)", None),
            Some(Color::rgb(0, 255, 0))
        );
        assert_eq!(
            parse_color("RebeccaPurple", None),
            Some(Color::rgb(102, 51, 153))
        );
        assert_eq!(
            parse_color("currentColor", Some(Color::rgb(9, 9, 9))),
            Some(Color::rgb(9, 9, 9))
        );
        assert_eq!(parse_color("oklch(50% 0.1 20)", None), None);
    }

    #[test]
    fn angles_and_urls() {
        assert_eq!(parse_angle("90deg"), Some(90.0));
        assert_eq!(parse_angle("0.25turn"), Some(90.0));
        assert_eq!(parse_angle("100grad"), Some(90.0));
        assert_eq!(parse_url("url(\"a b.png\")").as_deref(), Some("a b.png"));
    }
}
