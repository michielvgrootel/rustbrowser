//! URL parsing, resolution and normalisation.
//!
//! Deliberately *not* the full WHATWG URL state machine — that spec is mostly
//! legacy quirks — but a strict RFC-3986-ish parser plus the behaviours the rest
//! of the engine relies on:
//!
//! * scheme normalisation (lowercase, default ports dropped)
//! * dot-segment removal (`/a/../b` -> `/b`) per RFC 3986 5.2.4
//! * relative resolution against a base, including scheme-relative, query-only
//!   and empty references
//! * IDN hostnames through `idna`, and `file:` paths
//! * percent-encode/decode helpers shared with `frits-js`' `URL` object

use std::fmt;

/// A parsed, normalised URL. `query`/`fragment` keep their raw percent-encoded
/// form; `path` has had its dot segments removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    pub scheme: String,
    pub user: Option<String>,
    pub password: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    /// Always starts with `/` when there is an authority.
    pub path: String,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

/// Schemes whose "path" is opaque: no authority, no relative resolution.
const OPAQUE: [&str; 5] = ["data", "about", "blob", "javascript", "mailto"];

impl Url {
    /// Parse an absolute URL such as `https://example.com/x`.
    pub fn parse(input: &str) -> Result<Url, UrlError> {
        let trimmed = trim_control(input);
        if trimmed.is_empty() {
            return Err(UrlError::Empty);
        }
        let (rest, fragment) = split_fragment(trimmed);
        let (rest, query) = split_query(rest);
        let (scheme, after) = split_scheme(rest)?;
        let scheme = scheme.to_ascii_lowercase();

        if OPAQUE.contains(&scheme.as_str()) {
            return Ok(Url {
                scheme,
                user: None,
                password: None,
                host: None,
                port: None,
                path: after.to_string(),
                query,
                fragment,
            });
        }

        let (authority, path_part) = if let Some(r) = after.strip_prefix("//") {
            match r.find('/') {
                Some(i) => (&r[..i], &r[i..]),
                None => (r, ""),
            }
        } else if scheme == "file" {
            ("", after)
        } else {
            return Err(UrlError::MissingAuthority(scheme));
        };

        let (user, password, hostport) = split_userinfo(authority);
        let (host, port) = split_hostport(hostport, &scheme)?;
        // A port equal to the scheme default carries no information: drop it so
        // `http://x:80/` and `http://x/` compare, cache and dial identically.
        let port = port.filter(|p| *p != default_port(&scheme));
        let path = if path_part.is_empty() {
            "/".into()
        } else {
            normalize_path(path_part)
        };

        Ok(Url {
            scheme,
            user,
            password,
            host,
            port,
            path,
            query,
            fragment,
        })
    }

    /// Resolve `input` against `base`, the way a browser resolves an `href`.
    pub fn parse_relative(input: &str, base: Option<&Url>) -> Result<Url, UrlError> {
        let input = trim_control(input);
        if input.is_empty() {
            let mut u = base.ok_or(UrlError::Empty)?.clone();
            u.fragment = None;
            return Ok(u);
        }
        if let Some(body) = input.strip_prefix('#') {
            let mut u = base.ok_or(UrlError::RelativeWithoutBase)?.clone();
            u.fragment = Some(body.to_string());
            return Ok(u);
        }
        if has_scheme(input) {
            return Url::parse(input);
        }
        // Past this point the reference is definitely relative, so a base is
        // mandatory — a bare `foo.html` cannot be turned into a URL.
        let Some(base) = base else {
            return Err(UrlError::RelativeWithoutBase);
        };

        let (rest, fragment) = split_fragment(input);
        let (rest, query) = split_query(rest);

        if let Some(r) = rest.strip_prefix("//") {
            // Scheme-relative: keep the base scheme, adopt the new authority.
            let (authority, p) = match r.find('/') {
                Some(i) => (&r[..i], &r[i..]),
                None => (r, "/"),
            };
            let (_, _, hostport) = split_userinfo(authority);
            let (host, port) = split_hostport(hostport, &base.scheme)?;
            let port = port.filter(|p| *p != default_port(&base.scheme));
            return Ok(Url {
                scheme: base.scheme.clone(),
                user: None,
                password: None,
                host,
                port,
                path: normalize_path(p),
                query,
                fragment,
            });
        }
        let path = if rest.starts_with('/') {
            normalize_path(rest)
        } else if rest.is_empty() {
            base.path.clone()
        } else {
            normalize_path(&merge_paths(&base.path, rest))
        };
        Ok(Url {
            scheme: base.scheme.clone(),
            user: base.user.clone(),
            password: base.password.clone(),
            host: base.host.clone(),
            port: base.port,
            path,
            query,
            fragment,
        })
    }

    /// Same-origin test: scheme + host + port.
    pub fn is_same_origin(&self, other: &Url) -> bool {
        self.origin() == other.origin()
    }

    /// `https://example.com:8443` — the cache and cookie key prefix.
    pub fn origin(&self) -> String {
        match &self.host {
            Some(h) => format!("{}://{}{}", self.scheme, h, self.port_suffix()),
            None => format!("{}:", self.scheme),
        }
    }

    pub fn host_str(&self) -> &str {
        self.host.as_deref().unwrap_or("")
    }

    /// Port in force, including the scheme default.
    pub fn effective_port(&self) -> u16 {
        self.port.unwrap_or_else(|| default_port(&self.scheme))
    }

    pub fn has_authority(&self) -> bool {
        self.host.is_some()
    }

    /// Percent-decoded path segments.
    pub fn segments(&self) -> Vec<String> {
        self.path
            .split('/')
            .filter(|s| !s.is_empty())
            .map(decode)
            .collect()
    }

    /// Final path segment — download filenames and `<a download>`.
    pub fn basename(&self) -> String {
        self.segments().last().cloned().unwrap_or_default()
    }

    /// Directory part of the path, always ending in `/`.
    pub fn directory(&self) -> String {
        match self.path.rfind('/') {
            Some(i) => self.path[..=i].to_string(),
            None => "/".into(),
        }
    }

    /// Decoded `application/x-www-form-urlencoded` pairs, in order.
    pub fn query_pairs(&self) -> Vec<(String, String)> {
        let Some(q) = &self.query else {
            return Vec::new();
        };
        q.split('&')
            .filter(|p| !p.is_empty())
            .map(|p| match p.split_once('=') {
                Some((k, v)) => (decode_form(k), decode_form(v)),
                None => (decode_form(p), String::new()),
            })
            .collect()
    }

    pub fn query_param(&self, key: &str) -> Option<String> {
        self.query_pairs()
            .into_iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    /// Append or replace one query parameter, keeping the order stable.
    pub fn with_query_param(mut self, key: &str, value: &str) -> Url {
        let mut pairs = self.query_pairs();
        let k = key.to_string();
        match pairs.iter().position(|(pk, _)| *pk == k) {
            Some(i) => pairs[i].1 = value.to_string(),
            None => pairs.push((k, value.to_string())),
        }
        self.query = Some(
            pairs
                .iter()
                .map(|(k, v)| format!("{}={}", encode_form(k), encode_form(v)))
                .collect::<Vec<_>>()
                .join("&"),
        );
        self
    }

    /// The whole query, replaced by `pairs` — which is what a form submission is, rather than the
    /// adding-to of [`Url::with_query_param`]. A `GET` form does not amend the address it posts to: it
    /// writes a new query over the old, so a parameter the page left off the form is gone from the
    /// address the reader lands on. An empty list still yields a query of nothing at all, which is how a
    /// form with no named controls arrives as `?` and not as the bare action.
    ///
    /// The fragment goes with it. A submission has no place to put one, and leaving the old one glued to
    /// the end of a new query would be the reader carried somewhere the form never said.
    pub fn with_query(mut self, pairs: &[(String, String)]) -> Url {
        self.query = Some(
            pairs
                .iter()
                .map(|(k, v)| format!("{}={}", encode_form(k), encode_form(v)))
                .collect::<Vec<_>>()
                .join("&"),
        );
        self.fragment = None;
        self
    }

    /// Local filesystem path of a `file:` URL.
    pub fn to_file_path(&self) -> Option<String> {
        if self.scheme != "file" {
            return None;
        }
        match self.host.as_deref() {
            None | Some("") | Some("localhost") => Some(decode(&self.path)),
            Some(h) => Some(format!(
                "//{}/{}",
                h,
                decode(&self.path).trim_start_matches('/')
            )),
        }
    }

    /// `file:` URL for an absolute local path.
    pub fn from_file_path(path: &str) -> Url {
        let abs = if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/{}", path)
        };
        Url {
            scheme: "file".into(),
            user: None,
            password: None,
            host: Some(String::new()),
            port: None,
            path: encode(&abs, PATH_CHARS),
            query: None,
            fragment: None,
        }
    }

    pub fn is_file(&self) -> bool {
        self.scheme == "file"
    }

    /// Schemes treated as trustworthy (mixed-content rules key off this).
    pub fn is_secure(&self) -> bool {
        matches!(
            self.scheme.as_str(),
            "https" | "wss" | "file" | "data" | "blob"
        )
    }

    /// Canonical string — the cache key and history entry.
    pub fn serialize(&self) -> String {
        let mut s = String::with_capacity(48);
        s.push_str(&self.scheme);
        s.push(':');
        if self.host.is_some() || self.scheme == "file" {
            s.push_str("//");
            if let Some(u) = &self.user {
                s.push_str(&encode(u, USER_CHARS));
                if let Some(p) = &self.password {
                    s.push(':');
                    s.push_str(&encode(p, USER_CHARS));
                }
                s.push('@');
            }
            let host = self.host.as_deref().unwrap_or("");
            if host.contains(':') {
                s.push('[');
                s.push_str(host);
                s.push(']');
            } else {
                s.push_str(host);
            }
            s.push_str(&self.port_suffix());
        }
        s.push_str(&self.path);
        if let Some(q) = &self.query {
            s.push('?');
            s.push_str(q);
        }
        if let Some(f) = &self.fragment {
            s.push('#');
            s.push_str(f);
        }
        s
    }

    /// Canonical form minus the fragment: the `Referer` value and cache key.
    pub fn without_fragment(&self) -> String {
        let mut u = self.clone();
        u.fragment = None;
        u.serialize()
    }

    fn port_suffix(&self) -> String {
        match self.port {
            Some(p) if p != default_port(&self.scheme) => format!(":{}", p),
            _ => String::new(),
        }
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.serialize())
    }
}

/// Why a URL failed to parse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UrlError {
    Empty,
    MissingScheme,
    /// Scheme present but no `//authority` where one is required.
    MissingAuthority(String),
    /// A relative reference with no base to resolve against.
    RelativeWithoutBase,
    InvalidPort(String),
    InvalidHost(String),
}

impl std::fmt::Display for UrlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UrlError::Empty => f.write_str("empty URL"),
            UrlError::MissingScheme => f.write_str("missing URL scheme"),
            UrlError::MissingAuthority(s) => {
                write!(f, "URL scheme '{s}' needs an authority (//host)")
            }
            UrlError::RelativeWithoutBase => f.write_str("relative URL without a base"),
            UrlError::InvalidPort(p) => write!(f, "invalid port: {p}"),
            UrlError::InvalidHost(h) => write!(f, "invalid host: {h}"),
        }
    }
}

impl std::error::Error for UrlError {}

/// Scheme default port; `0` for schemes without one.
pub fn default_port(scheme: &str) -> u16 {
    match scheme {
        "http" | "ws" => 80,
        "https" | "wss" => 443,
        "ftp" => 21,
        _ => 0,
    }
}

/// Strip surrounding whitespace and the ASCII control characters browsers drop.
fn trim_control(s: &str) -> &str {
    let s = s.trim();
    let start = s
        .find(|c: char| !(c.is_ascii_control() || c == ' '))
        .unwrap_or(0);
    let bytes = s.as_bytes();
    let mut end = bytes.len();
    while end > start && (bytes[end - 1].is_ascii_control() || bytes[end - 1] == b' ') {
        end -= 1;
    }
    &s[start..end]
}

fn split_scheme(s: &str) -> Result<(&str, &str), UrlError> {
    match rest_after_scheme(s) {
        Some((scheme, rest)) if !scheme.is_empty() => Ok((scheme, rest)),
        _ => Err(UrlError::MissingScheme),
    }
}

/// Peek: does this string start with `<scheme>:`? Returns scheme + remainder.
fn rest_after_scheme(s: &str) -> Option<(&str, &str)> {
    let idx = s.find(':')?;
    let (scheme, rest) = (&s[..idx], &s[idx + 1..]);
    if scheme.is_empty() || !scheme.bytes().all(is_scheme_char) {
        return None;
    }
    Some((scheme, rest))
}

/// `C:/temp/x` looks like a scheme but is not one: require two letters, or a
/// single letter followed by `//`.
fn has_scheme(s: &str) -> bool {
    match rest_after_scheme(s) {
        Some((scheme, rest)) => scheme.len() >= 2 || rest.starts_with("//"),
        None => false,
    }
}

fn is_scheme_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.'
}

fn split_fragment(s: &str) -> (&str, Option<String>) {
    match s.split_once('#') {
        Some((a, f)) => (a, Some(f.to_string())),
        None => (s, None),
    }
}

fn split_query(s: &str) -> (&str, Option<String>) {
    match s.find('?') {
        Some(i) => (&s[..i], Some(s[i + 1..].to_string())),
        None => (s, None),
    }
}

/// `user:pass@host` -> userinfo + hostport. The host cannot contain `@`, so the
/// *last* `@` separates them.
fn split_userinfo(a: &str) -> (Option<String>, Option<String>, &str) {
    match a.rfind('@') {
        Some(i) => {
            let info = &a[..i];
            match info.split_once(':') {
                Some((u, p)) => (Some(u.to_string()), Some(p.to_string()), &a[i + 1..]),
                None => (Some(info.to_string()), None, &a[i + 1..]),
            }
        }
        None => (None, None, a),
    }
}

fn split_hostport(hp: &str, scheme: &str) -> Result<(Option<String>, Option<u16>), UrlError> {
    if hp.is_empty() {
        return Ok((Some(String::new()), None));
    }
    let (host, port) = if let Some(rest) = hp.strip_prefix('[') {
        match rest.find(']') {
            Some(i) => {
                let h = &rest[..i];
                let after = &rest[i + 1..];
                let p = match after.strip_prefix(':') {
                    Some(p) => parse_port(p)?,
                    None if after.is_empty() => None,
                    None => return Err(UrlError::InvalidHost(hp.to_string())),
                };
                (h.to_string(), p)
            }
            None => return Err(UrlError::InvalidHost(hp.to_string())),
        }
    } else {
        match hp.rsplit_once(':') {
            Some((h, p)) if !h.is_empty() => (h.to_string(), parse_port(p)?),
            _ => (hp.to_string(), None),
        }
    };
    Ok((Some(normalize_host(&host, scheme)?), port))
}

/// `None` for an empty port (`http://x:/p`), which just means "the default".
fn parse_port(p: &str) -> Result<Option<u16>, UrlError> {
    if p.is_empty() {
        return Ok(None);
    }
    if !p.bytes().all(|b| b.is_ascii_digit()) {
        return Err(UrlError::InvalidPort(p.to_string()));
    }
    p.parse::<u32>()
        .ok()
        .filter(|v| *v <= 65535)
        .map(|v| Some(v as u16))
        .ok_or_else(|| UrlError::InvalidPort(p.to_string()))
}

/// Lowercase, punycode-decode for display, drop the root trailing dot.
fn normalize_host(h: &str, _scheme: &str) -> Result<String, UrlError> {
    if h.is_empty() {
        return Ok(String::new());
    }
    let lower = h.to_ascii_lowercase();
    let stripped = lower.strip_suffix('.').unwrap_or(&lower).to_string();
    if stripped.starts_with("xn--") || stripped.contains(".xn--") {
        return Ok(idna::domain_to_unicode(&stripped).0);
    }
    Ok(stripped)
}

/// Hosts we can actually dial: IPv4, IPv6 (bracketed or not) or a DNS name.
/// `Url` stores IPv6 without brackets, so both spellings are accepted.
pub fn host_is_dialable(h: &str) -> bool {
    if h.is_empty() {
        return false;
    }
    if let Some(inner) = h.strip_prefix('[') {
        let inner = inner.strip_suffix(']').unwrap_or(inner);
        return !inner.is_empty()
            && inner
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.' | b'%'));
    }
    if h.contains(':') {
        return h
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.' | b'%'));
    }
    h.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'%'))
}

/// RFC 3986 5.2.4: remove `.` and `..` segments.
pub fn normalize_path(path: &str) -> String {
    let absolute = path.starts_with('/');
    let mut out: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => continue,
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    let mut s = String::with_capacity(path.len());
    if absolute {
        s.push('/');
    }
    s.push_str(&out.join("/"));
    if path.ends_with('/') && !s.ends_with('/') {
        s.push('/');
    }
    if s.is_empty() {
        s.push('/');
    }
    s
}

/// RFC 3986 5.2.3: merge a relative path onto the base directory.
pub fn merge_paths(base_path: &str, rel: &str) -> String {
    let dir = match base_path.rfind('/') {
        Some(i) => &base_path[..=i],
        None => "/",
    };
    format!("{}{}", dir, rel)
}

/// Percent-decode, tolerating a stray `%` that is not a valid escape.
pub fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(hi), Some(lo)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(hi * 16 + lo);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Percent-decode with `+` meaning space, for form data.
pub fn decode_form(s: &str) -> String {
    decode(&s.replace('+', " "))
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Path safe set (RFC 3986 pchar without `%`, which we always re-encode).
const PATH_CHARS: &str = "/:@-._~!$&'()*+,;=";
const USER_CHARS: &str = "-._~!$&'()*+,;=";
const FORM_SAFE: &str = "-._~";

/// Percent-encode everything outside alphanumerics plus `keep`.
pub fn encode(s: &str, keep: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || keep.as_bytes().contains(&b) {
            out.push(b as char);
        } else {
            out.push('%');
            out.push_str(&format!("{:02X}", b));
        }
    }
    out
}

/// `application/x-www-form-urlencoded` component encoding.
pub fn encode_form(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b == b' ' {
            out.push('+');
        } else if b.is_ascii_alphanumeric() || FORM_SAFE.as_bytes().contains(&b) {
            out.push(b as char);
        } else {
            out.push('%');
            out.push_str(&format!("{:02X}", b));
        }
    }
    out
}

/// Encode a whole path, preserving `/` separators.
pub fn encode_path(path: &str) -> String {
    encode(path, PATH_CHARS)
}

/// IDN to ASCII (punycode) — used when dialing, after display normalisation.
pub fn host_to_ascii(host: &str) -> String {
    if host.is_ascii() {
        return host.to_ascii_lowercase();
    }
    idna::domain_to_ascii(host).unwrap_or_else(|_| host.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn parses_full_url() {
        let url = u("HTTPS://User:Pa55@Example.COM:8443/a/b?x=1&y=2#frag");
        assert_eq!(url.scheme, "https");
        assert_eq!(url.user.as_deref(), Some("User"));
        assert_eq!(url.password.as_deref(), Some("Pa55"));
        assert_eq!(url.host_str(), "example.com");
        assert_eq!(url.port, Some(8443));
        assert_eq!(url.path, "/a/b");
        assert_eq!(url.query.as_deref(), Some("x=1&y=2"));
        assert_eq!(url.fragment.as_deref(), Some("frag"));
        assert_eq!(
            url.serialize(),
            "https://User:Pa55@example.com:8443/a/b?x=1&y=2#frag"
        );
    }

    #[test]
    fn default_ports_are_dropped() {
        assert_eq!(
            u("https://example.com:443/").serialize(),
            "https://example.com/"
        );
        assert_eq!(u("http://example.com:80/x").port, None);
        assert_eq!(u("https://example.com:8443/").effective_port(), 8443);
        assert_eq!(u("http://example.com/").effective_port(), 80);
    }

    #[test]
    fn empty_path_becomes_root() {
        assert_eq!(u("https://example.com").path, "/");
        assert_eq!(u("https://example.com").serialize(), "https://example.com/");
    }

    #[test]
    fn dot_segments_are_removed() {
        assert_eq!(u("https://e.com/a/b/../c").path, "/a/c");
        assert_eq!(u("https://e.com/a/./b").path, "/a/b");
        assert_eq!(u("https://e.com/../x").path, "/x");
        assert_eq!(u("https://e.com/a/b/").path, "/a/b/");
    }

    #[test]
    fn relative_resolution() {
        let base = u("https://example.com/docs/index.html?q=1#old");
        let r = |s: &str| Url::parse_relative(s, Some(&base)).unwrap().serialize();
        assert_eq!(r("style.css"), "https://example.com/docs/style.css");
        assert_eq!(r("../up.png"), "https://example.com/up.png");
        assert_eq!(r("/root.js"), "https://example.com/root.js");
        assert_eq!(r("./a/b"), "https://example.com/docs/a/b");
        assert_eq!(r("?q=2"), "https://example.com/docs/index.html?q=2");
        assert_eq!(r("#new"), "https://example.com/docs/index.html?q=1#new");
        assert_eq!(r(""), "https://example.com/docs/index.html?q=1");
        assert_eq!(r("//cdn.example.net/x.js"), "https://cdn.example.net/x.js");
        assert_eq!(r("http://other.org/a"), "http://other.org/a");
    }

    #[test]
    fn relative_without_base_is_an_error() {
        assert_eq!(
            Url::parse_relative("foo.html", None),
            Err(UrlError::RelativeWithoutBase)
        );
    }

    #[test]
    fn windows_path_is_not_a_scheme() {
        let base = u("file:///tmp/index.html");
        let r = Url::parse_relative("C:/temp/x.html", Some(&base)).unwrap();
        assert_eq!(r.path, "/tmp/C:/temp/x.html");
    }

    #[test]
    fn opaque_schemes_keep_the_rest_verbatim() {
        let d = u("data:text/html,<h1>hi</h1>");
        assert_eq!(d.path, "text/html,<h1>hi</h1>");
        assert_eq!(d.serialize(), "data:text/html,<h1>hi</h1>");
        assert!(!d.has_authority());
        assert_eq!(u("about:blank").path, "blank");
        assert_eq!(u("mailto:a@b.com").path, "a@b.com");
        assert_eq!(u("javascript:void(0)").scheme, "javascript");
    }

    #[test]
    fn file_urls_round_trip_paths() {
        let f = u("file:///tmp/a%20b.html");
        assert!(f.is_file());
        assert_eq!(f.to_file_path().unwrap(), "/tmp/a b.html");
        assert_eq!(f.serialize(), "file:///tmp/a%20b.html");
        assert_eq!(
            Url::from_file_path("/tmp/a b.html").serialize(),
            "file:///tmp/a%20b.html"
        );
    }

    #[test]
    fn query_helpers() {
        let url = u("https://e.com/s?q=hello+world&lang=nl&empty");
        assert_eq!(url.query_param("q").as_deref(), Some("hello world"));
        assert_eq!(url.query_param("lang").as_deref(), Some("nl"));
        assert_eq!(url.query_param("missing"), None);
        assert_eq!(
            url.query_pairs(),
            vec![
                ("q".into(), "hello world".into()),
                ("lang".into(), "nl".into()),
                ("empty".into(), String::new())
            ]
        );
        let added = u("https://e.com/s?a=1").with_query_param("b", "two words");
        assert_eq!(added.query.as_deref(), Some("a=1&b=two+words"));
        let replaced = u("https://e.com/s?a=1").with_query_param("a", "2");
        assert_eq!(replaced.query.as_deref(), Some("a=2"));

        // A form's pairs are the whole of the new query, not an amendment to the old one.
        let pairs = vec![
            ("q".to_string(), "two words".to_string()),
            ("empty".to_string(), String::new()),
        ];
        let sent = u("https://e.com/s?a=1&lang=nl#frag").with_query(&pairs);
        assert_eq!(sent.query.as_deref(), Some("q=two+words&empty="));
        assert_eq!(
            sent.fragment, None,
            "the fragment a submission did not write goes"
        );
        assert_eq!(sent.serialize(), "https://e.com/s?q=two+words&empty=");
        assert_eq!(
            u("https://e.com/s").with_query(&[]).query.as_deref(),
            Some(""),
            "a form with nothing on it still submits, `?` and all"
        );
    }

    #[test]
    fn origins() {
        let a = u("https://example.com/a");
        let b = u("https://example.com/b?x=1");
        let c = u("https://other.com/b");
        let d = u("https://example.com:8443/b");
        assert!(a.is_same_origin(&b));
        assert!(!a.is_same_origin(&c));
        assert!(!a.is_same_origin(&d));
        assert_eq!(a.origin(), "https://example.com");
        assert_eq!(d.origin(), "https://example.com:8443");
    }

    #[test]
    fn segments_and_basename() {
        let url = u("https://e.com/a/b%20c/file.tar.gz");
        assert_eq!(url.segments(), vec!["a", "b c", "file.tar.gz"]);
        assert_eq!(url.basename(), "file.tar.gz");
        assert_eq!(url.directory(), "/a/b%20c/");
    }

    #[test]
    fn idn_hosts() {
        assert_eq!(host_to_ascii("münchen.de"), "xn--mnchen-3ya.de");
        assert_eq!(u("https://xn--mnchen-3ya.de/").host_str(), "münchen.de");
        assert_eq!(u("https://EXAMPLE.com./").host_str(), "example.com");
    }

    #[test]
    fn ipv6_literals() {
        let url = u("http://[::1]:8080/x");
        assert_eq!(url.host_str(), "::1");
        assert_eq!(url.port, Some(8080));
        assert_eq!(url.serialize(), "http://[::1]:8080/x");
        assert!(host_is_dialable(url.host_str()));
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(Url::parse(""), Err(UrlError::Empty));
        assert_eq!(Url::parse("not a url"), Err(UrlError::MissingScheme));
        assert!(matches!(
            Url::parse("https://example.com:abc"),
            Err(UrlError::InvalidPort(_))
        ));
        assert!(matches!(
            Url::parse("http:/example.com"),
            Err(UrlError::MissingAuthority(_))
        ));
        // mailto is opaque, so its '@' is not an authority separator.
        assert_eq!(u("mailto:a@b.com").host, None);
    }

    #[test]
    fn percent_helpers() {
        assert_eq!(decode("%41%20%C3%A9"), "A é");
        assert_eq!(decode("100%"), "100%");
        assert_eq!(decode_form("a+b"), "a b");
        assert_eq!(encode_form("a b&c=d"), "a+b%26c%3Dd");
        assert_eq!(encode_path("/a b/c?d"), "/a%20b/c%3Fd");
    }

    #[test]
    fn trims_leading_and_trailing_noise() {
        assert_eq!(u("  https://example.com/x\r\n").path, "/x");
    }

    #[test]
    fn security_flags() {
        assert!(u("https://a.com/").is_secure());
        assert!(!u("http://a.com/").is_secure());
        assert!(u("file:///a").is_secure());
    }
}
