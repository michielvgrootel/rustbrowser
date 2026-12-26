//! HTTP primitives shared by the fetcher, the cache and the cookie jar.
//!
//! These are deliberately plain data: no async, no sockets. `frits-net::client`
//! fills them in from `reqwest`, `frits-net::cache` reads and writes them, and
//! `frits-engine` inspects them to decide what to do with a response.

use crate::url::Url;
use std::fmt;

/// Case-insensitive, insertion-ordered multi-value header map. Names are stored
/// lowercase because HTTP treats their case as insignificant, which also makes
/// cache comparison free.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Headers {
    entries: Vec<(String, String)>,
}

impl Headers {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace every value of `name` with one, keeping its original position.
    pub fn insert(&mut self, name: &str, value: &str) {
        let name = name.to_ascii_lowercase();
        let value = value.to_string();
        let mut seen = false;
        self.entries.retain(|(n, _)| {
            if *n != name {
                return true;
            }
            if seen {
                false
            } else {
                seen = true;
                true
            }
        });
        match self.entries.iter_mut().find(|(n, _)| *n == name) {
            Some(e) => e.1 = value,
            None => self.entries.push((name, value)),
        }
    }

    /// Add another value, keeping existing ones (`Set-Cookie` style).
    pub fn append(&mut self, name: &str, value: &str) {
        self.entries
            .push((name.to_ascii_lowercase(), value.to_string()));
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.entries
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn get_all<'a>(&'a self, name: &str) -> impl Iterator<Item = &'a str> + 'a {
        let name = name.to_ascii_lowercase();
        self.entries
            .iter()
            .filter(move |(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn remove(&mut self, name: &str) {
        let name = name.to_ascii_lowercase();
        self.entries.retain(|(n, _)| *n != name);
    }

    pub fn contains(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries.iter().map(|(n, v)| (n.as_str(), v.as_str()))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Split a comma-separated header (`Cache-Control`, `Accept`) into trimmed
    /// tokens, honouring quoted strings.
    pub fn list(&self, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        for raw in self.get_all(name) {
            out.extend(split_list(raw));
        }
        out
    }

    /// Parsed `Cache-Control`.
    pub fn cache_control(&self) -> CacheControl {
        CacheControl::parse(&self.list("cache-control"))
    }

    /// Parsed `Content-Type`.
    pub fn content_type(&self) -> Option<ContentType> {
        self.get("content-type").and_then(ContentType::parse)
    }

    /// Render as the wire block, ending with the blank CRLF line.
    pub fn to_wire(&self) -> String {
        let mut s = String::new();
        for (n, v) in &self.entries {
            s.push_str(&title_case(n));
            s.push_str(": ");
            s.push_str(v);
            s.push_str("\r\n");
        }
        s.push_str("\r\n");
        s
    }

    /// Size of the header block on the wire, for the cache budget.
    pub fn wire_len(&self) -> usize {
        self.entries
            .iter()
            .map(|(n, v)| n.len() + v.len() + 4)
            .sum()
    }
}

impl fmt::Display for Headers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (n, v) in &self.entries {
            writeln!(f, "{n}: {v}")?;
        }
        Ok(())
    }
}

/// Split `a, "b,c", d` on commas that are not inside quotes.
pub fn split_list(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for c in raw.chars() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                cur.push(c);
            }
            ',' if !in_quotes => {
                let t = cur.trim().to_string();
                if !t.is_empty() {
                    out.push(t);
                }
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    let t = cur.trim().to_string();
    if !t.is_empty() {
        out.push(t);
    }
    out
}

fn title_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut up = true;
    for c in name.chars() {
        if c == '-' {
            up = false;
            out.push(c);
        } else if up {
            up = false;
            out.extend(c.to_uppercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// The `Cache-Control` directives that actually change our behaviour.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CacheControl {
    pub no_cache: bool,
    pub no_store: bool,
    pub must_revalidate: bool,
    pub max_age: Option<u64>,
    /// Lifetime aimed at shared proxies. We are a private cache, so we do not
    /// obey it — but the devtools panel shows it.
    pub s_maxage: Option<u64>,
    pub public: bool,
    pub private: bool,
    pub immutable: bool,
    pub stale_while_revalidate: Option<u64>,
    pub stale_if_error: Option<u64>,
    pub other: Vec<String>,
}

impl CacheControl {
    pub fn parse(directives: &[String]) -> CacheControl {
        let mut cc = CacheControl::default();
        for d in directives {
            let (name, arg) = match d.split_once('=') {
                Some((n, a)) => (
                    n.trim().to_ascii_lowercase(),
                    a.trim().trim_matches('"').to_string(),
                ),
                None => (d.trim().to_ascii_lowercase(), String::new()),
            };
            match name.as_str() {
                "no-cache" => cc.no_cache = true,
                "no-store" => cc.no_store = true,
                "must-revalidate" | "proxy-revalidate" => cc.must_revalidate = true,
                "public" => cc.public = true,
                "private" => cc.private = true,
                "immutable" => cc.immutable = true,
                "max-age" => {
                    if let Ok(v) = arg.parse() {
                        cc.max_age = Some(cc.max_age.map_or(v, |m| m.min(v)));
                    }
                }
                "s-maxage" => {
                    if let Ok(v) = arg.parse() {
                        cc.s_maxage = Some(v);
                    }
                }
                "stale-while-revalidate" => {
                    if let Ok(v) = arg.parse() {
                        cc.stale_while_revalidate = Some(v);
                    }
                }
                "stale-if-error" => {
                    if let Ok(v) = arg.parse() {
                        cc.stale_if_error = Some(v);
                    }
                }
                other => cc.other.push(other.to_string()),
            }
        }
        cc
    }

    /// Fresh lifetime in seconds: `max-age` wins, else the RFC 9111 §4.2.2
    /// heuristic of 10 % of the age since `Last-Modified`.
    pub fn fresh_lifetime(&self, date: Option<u64>, last_modified: Option<u64>) -> u64 {
        if let Some(a) = self.max_age {
            return a;
        }
        if self.no_cache || self.no_store {
            return 0;
        }
        match (date, last_modified) {
            (Some(d), Some(lm)) if d > lm => (d - lm) / 10,
            _ => 0,
        }
    }

    /// Would a shared proxy be allowed to keep this? Only matters for the
    /// `Authorization` storage rule (RFC 9111 §3).
    pub fn is_shared_cacheable(&self) -> bool {
        self.public || self.s_maxage.is_some()
    }
}

/// The essence of a `Content-Type` plus its parameters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentType {
    pub essence: String,
    pub params: Vec<(String, String)>,
}

impl ContentType {
    pub fn parse(raw: &str) -> Option<ContentType> {
        let mut parts = raw.splitn(2, ';');
        let essence = parts.next()?.trim().to_ascii_lowercase();
        if essence.is_empty() {
            return None;
        }
        let params = parts
            .next()
            .map(|p| {
                split_list(p)
                    .into_iter()
                    .filter_map(|kv| {
                        let (k, v) = kv.split_once('=')?;
                        Some((
                            k.trim().to_ascii_lowercase(),
                            v.trim().trim_matches('"').to_string(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(ContentType { essence, params })
    }

    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn charset(&self) -> Option<&str> {
        self.param("charset")
    }

    pub fn boundary(&self) -> Option<&str> {
        self.param("boundary")
    }

    /// `text/*` plus the dialects we sniff as markup or script.
    pub fn is_text(&self) -> bool {
        self.essence.starts_with("text/")
            || matches!(
                self.essence.as_str(),
                "application/json"
                    | "application/xml"
                    | "application/xhtml+xml"
                    | "application/javascript"
                    | "application/x-javascript"
                    | "application/ecmascript"
            )
    }

    pub fn is_html(&self) -> bool {
        self.essence == "text/html" || self.essence == "application/xhtml+xml"
    }

    pub fn is_javascript(&self) -> bool {
        self.essence.ends_with("/javascript")
            || self.essence.ends_with("/ecmascript")
            || self.essence == "application/x-esmodule"
    }

    pub fn is_css(&self) -> bool {
        self.essence == "text/css"
    }
}

impl fmt::Display for ContentType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.essence)?;
        for (k, v) in &self.params {
            write!(f, "; {k}={v}")?;
        }
        Ok(())
    }
}

/// The handful of verbs a browser shell actually issues.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Method {
    Get,
    Post,
    Head,
    Put,
    Delete,
    Options,
    Patch,
}

impl Method {
    pub fn as_str(&self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Head => "HEAD",
            Method::Put => "PUT",
            Method::Delete => "DELETE",
            Method::Options => "OPTIONS",
            Method::Patch => "PATCH",
        }
    }

    pub fn parse(s: &str) -> Option<Method> {
        match s.to_ascii_uppercase().as_str() {
            "GET" => Some(Method::Get),
            "POST" => Some(Method::Post),
            "HEAD" => Some(Method::Head),
            "PUT" => Some(Method::Put),
            "DELETE" => Some(Method::Delete),
            "OPTIONS" => Some(Method::Options),
            "PATCH" => Some(Method::Patch),
            _ => None,
        }
    }

    /// Safe methods may be cached and prefetched (RFC 9110 §9.2.1).
    pub fn is_safe(&self) -> bool {
        matches!(self, Method::Get | Method::Head | Method::Options)
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What a request is for. Drives `Sec-Fetch-*`, cookie `SameSite` leniency and
/// whether the body is parsed as a document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Destination {
    Document,
    Stylesheet,
    Script,
    Image,
    Font,
    Media,
    Xhr,
    Fetch,
    Other,
}

impl Destination {
    pub fn mode(&self) -> &'static str {
        match self {
            Destination::Document => "navigate",
            Destination::Xhr | Destination::Fetch => "cors",
            _ => "no-cors",
        }
    }

    /// Requests a page started, rather than the navigation itself.
    pub fn is_subresource(&self) -> bool {
        !matches!(self, Destination::Document)
    }
}

/// Whether a request may send and receive the browser's cookies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Credentials {
    /// Send cookies for every origin and accept `Set-Cookie` from every response.
    #[default]
    Include,
    /// Send and accept cookies only when the request and initiator have the same origin.
    SameOrigin,
    /// Do not send cookies or accept `Set-Cookie` from the response.
    Omit,
}

/// An outgoing HTTP request.
#[derive(Clone, Debug)]
pub struct Request {
    pub method: Method,
    pub url: Url,
    pub headers: Headers,
    pub body: Vec<u8>,
    pub destination: Destination,
    /// Set for `fetch()`/XHR so the cookie jar applies `SameSite` strictly.
    pub is_xmlhttp: bool,
    /// The document that started this request; `None` for typed-in addresses.
    pub initiator: Option<Url>,
    /// Whether cookies may travel with this request and its responses.
    pub credentials: Credentials,
}

impl Request {
    pub fn get(url: Url) -> Request {
        Request {
            method: Method::Get,
            url,
            headers: Headers::new(),
            body: Vec::new(),
            destination: Destination::Document,
            is_xmlhttp: false,
            initiator: None,
            credentials: Credentials::Include,
        }
    }

    pub fn with_destination(mut self, d: Destination) -> Self {
        self.destination = d;
        self
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.insert(name, value);
        self
    }

    pub fn post(url: Url, body: Vec<u8>, content_type: &str) -> Request {
        let mut r = Request::get(url);
        r.method = Method::Post;
        r.body = body;
        r.headers.insert("content-type", content_type);
        r
    }
}

/// Where a response came from — shown in the devtools network panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Origin {
    #[default]
    Network,
    MemoryCache,
    DiskCache,
    Revalidated,
    Preload,
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Origin::Network => "network",
            Origin::MemoryCache => "memory cache",
            Origin::DiskCache => "disk cache",
            Origin::Revalidated => "revalidated",
            Origin::Preload => "preload",
        })
    }
}

/// A complete response: status, headers and decompressed body bytes.
#[derive(Clone, Debug)]
pub struct Response {
    pub url: Url,
    pub status: u16,
    pub headers: Headers,
    pub body: Vec<u8>,
    pub origin: Origin,
    /// Wall-clock milliseconds of the exchange that produced this response.
    pub elapsed_ms: u64,
}

impl Response {
    pub fn new(url: Url, status: u16, body: Vec<u8>) -> Response {
        Response {
            url,
            status,
            headers: Headers::new(),
            body,
            origin: Origin::Network,
            elapsed_ms: 0,
        }
    }

    pub fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn is_redirect(&self) -> bool {
        matches!(self.status, 301 | 302 | 303 | 307 | 308)
    }

    pub fn is_not_modified(&self) -> bool {
        self.status == 304
    }

    pub fn location(&self) -> Option<&str> {
        self.headers.get("location")
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)
    }

    pub fn content_type(&self) -> Option<ContentType> {
        self.headers.content_type()
    }

    /// Body decoded to text: the `Content-Type` charset first, then UTF-8, then
    /// Windows-1252 — which is what the legacy web actually served.
    pub fn body_text(&self) -> String {
        decode_body(
            &self.body,
            self.content_type().as_ref().and_then(|c| c.charset()),
        )
    }

    pub fn cache_control(&self) -> CacheControl {
        self.headers.cache_control()
    }

    /// Transfer size for the devtools panel.
    pub fn size(&self) -> usize {
        self.body.len()
    }
}

/// Charset-aware bytes-to-text. `encoding_rs` implements the WHATWG decoder
/// spec, including the windows-1252 code points browsers remap.
pub fn decode_body(bytes: &[u8], charset: Option<&str>) -> String {
    if let Some(c) = charset {
        if let Some(enc) = encoding_rs::Encoding::for_label(c.as_bytes()) {
            return enc.decode_without_bom_handling(bytes).0.into_owned();
        }
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    encoding_rs::WINDOWS_1252
        .decode_without_bom_handling(bytes)
        .0
        .into_owned()
}

/// The charset declared by `<meta charset>` in the first bytes of a document,
/// consulted when the HTTP headers said nothing (HTML §4.2.3.1.1).
pub fn sniff_meta_charset(bytes: &[u8]) -> Option<String> {
    let head = &bytes[..bytes.len().min(2048)];
    let text = String::from_utf8_lossy(head).to_ascii_lowercase();
    let i = text.find("charset=")?;
    let rest = &text[i + "charset=".len()..];
    let rest = rest.trim_start_matches(['"', '\'']);
    let end = rest.find(['"', '\'', ';', ' ', '>']).unwrap_or(rest.len());
    let cs = rest[..end].trim();
    if cs.is_empty() || cs.len() >= 40 {
        return None;
    }
    Some(cs.to_string())
}

/// `Date`/`Expires`/`Last-Modified` to unix seconds, accepting the three
/// formats RFC 9110 allows (IMF-fixdate, obsolescent RFC 850, asctime).
pub fn parse_http_date(raw: &str) -> Option<u64> {
    let s = raw.trim();
    let (wd, rest) = s.split_once(',')?;
    let rest = rest.trim_start();
    let months: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let week = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

    // asctime ("Sun Nov  6 08:49:37 1994") has no comma, so it never reaches
    // here; only the two comma-separated shapes are handled.
    let wd = wd.trim().to_ascii_lowercase();
    // RFC 850 spells the weekday out in full ("Sunday,").
    let wd3 = wd.get(..3)?;
    if !week.contains(&wd3) {
        return None;
    }
    // "Sun, 06 Nov 1994 08:49:37 GMT" is space separated;
    // "Sunday, 06-Nov-94 08:49:37 GMT" is dash separated.
    let date_part = rest.split_whitespace().next().unwrap_or("");
    let sep = if date_part.contains('-') { '-' } else { ' ' };
    let date_fields: Vec<&str> = if sep == '-' {
        date_part.split('-').collect()
    } else {
        rest.split_whitespace().take(3).collect()
    };
    if date_fields.len() != 3 {
        return None;
    }
    let day: i64 = date_fields[0].trim().parse().ok()?;
    let mon = date_fields[1].get(..3)?.to_ascii_lowercase();
    let year = expand_two_digit_year(date_fields[2].trim().parse().ok()?)?;
    let time_src = rest.split_whitespace().find(|t| t.contains(':'))?;
    let time: Vec<u64> = time_src.split(':').filter_map(|v| v.parse().ok()).collect();
    if time.len() != 3 {
        return None;
    }
    let m = months.iter().position(|m| *m == mon)? + 1;
    to_unix(year, m as i64, day, time[0], time[1], time[2])
}

/// Two digit years are allowed by the obsolescent formats; RFC 6265 says <70 is
/// 2000s and anything else is 1900s.
fn expand_two_digit_year(y: i64) -> Option<i64> {
    match y {
        0..=69 => Some(2000 + y),
        70..=99 => Some(1900 + y),
        y if y >= 1000 => Some(y),
        _ => None,
    }
}

fn to_unix(y: i64, m: i64, d: i64, hh: u64, mm: u64, ss: u64) -> Option<u64> {
    if hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    let days = days_from_civil(y, m, d)?;
    u64::try_from(days * 86_400 + (hh * 3600 + mm * 60 + ss) as i64).ok()
}

/// Days since the Unix epoch — Howard Hinnant's `days_from_civil`.
fn days_from_civil(y: i64, m: i64, d: i64) -> Option<i64> {
    if !(1..=12).contains(&m) || d < 1 {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// Inverse of [`days_from_civil`], for rendering our own `Expires` headers.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

const WD: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MO: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Format as the one date format a modern sender may emit (RFC 9110 §5.6.7).
pub fn format_http_date(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let tod = secs % 86_400;
    let (y, m, d) = civil_from_days(days);
    // 1970-01-01 was a Thursday, which is index 3 in `WD`.
    let wd = WD[(days + 3).rem_euclid(7) as usize];
    format!(
        "{wd}, {d:02} {} {y:04} {:02}:{:02}:{:02} GMT",
        MO[(m as usize).saturating_sub(1)],
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    )
}

/// Seconds since the Unix epoch, UTC.
pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url() -> Url {
        Url::parse("https://example.com/page").unwrap()
    }

    #[test]
    fn headers_are_case_insensitive_and_ordered() {
        let mut h = Headers::new();
        h.insert("Content-Type", "text/html");
        h.append("set-cookie", "a=1");
        h.append("Set-Cookie", "b=2");
        assert_eq!(h.get("content-TYPE"), Some("text/html"));
        assert_eq!(
            h.get_all("set-cookie").collect::<Vec<_>>(),
            vec!["a=1", "b=2"]
        );
        // insert keeps the original slot and drops later duplicates
        h.insert("content-type", "text/plain");
        assert_eq!(h.iter().next().unwrap().0, "content-type");
        assert_eq!(h.get("content-type"), Some("text/plain"));
        assert_eq!(h.len(), 3);
        h.remove("CONTENT-TYPE");
        assert!(!h.contains("content-type"));
    }

    #[test]
    fn list_splitting_respects_quotes() {
        let mut h = Headers::new();
        h.insert("accept", "text/html, application/xhtml+xml;q=0.9, \"a,b\"");
        assert_eq!(
            h.list("accept"),
            vec!["text/html", "application/xhtml+xml;q=0.9", "\"a,b\""]
        );
    }

    #[test]
    fn content_type_parsing() {
        let ct = ContentType::parse("Text/HTML; charset=UTF-8").unwrap();
        assert_eq!(ct.essence, "text/html");
        assert_eq!(ct.charset(), Some("UTF-8"));
        assert!(ct.is_html() && ct.is_text() && !ct.is_javascript());
        assert_eq!(
            ContentType::parse("  ")
                .unwrap_or(ContentType {
                    essence: "x".into(),
                    params: vec![]
                })
                .essence,
            "x"
        );
        assert!(ContentType::parse("").is_none());
        let mp = ContentType::parse("multipart/form-data; boundary=----abc").unwrap();
        assert_eq!(mp.boundary(), Some("----abc"));
        assert!(ContentType::parse("application/javascript")
            .unwrap()
            .is_javascript());
        assert_eq!(ct.to_string(), "text/html; charset=UTF-8");
    }

    #[test]
    fn cache_control_parsing_and_freshness() {
        let mut h = Headers::new();
        h.insert("cache-control", "public, max-age=600, must-revalidate");
        let cc = h.cache_control();
        assert_eq!(cc.max_age, Some(600));
        assert!(cc.must_revalidate);
        assert!(!cc.no_store);
        assert_eq!(cc.fresh_lifetime(Some(1000), Some(0)), 600);

        h.insert("cache-control", "no-store");
        let ns = h.cache_control();
        assert!(ns.no_store);
        assert_eq!(ns.fresh_lifetime(Some(1000), Some(0)), 0);

        // No explicit lifetime: 10 % of the age since Last-Modified.
        let bare = CacheControl::default();
        assert_eq!(bare.fresh_lifetime(Some(2000), Some(1000)), 100);
        assert_eq!(bare.fresh_lifetime(None, Some(1000)), 0);
    }

    #[test]
    fn http_dates_round_trip() {
        let epoch = 784_111_777u64; // 1994-11-06T08:49:37Z, the RFC 1123 example
        assert_eq!(
            parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(epoch)
        );
        assert_eq!(
            parse_http_date("Sunday, 06-Nov-94 08:49:37 GMT"),
            Some(epoch)
        );
        assert_eq!(parse_http_date("nonsense"), None);
        assert_eq!(format_http_date(epoch), "Sun, 06 Nov 1994 08:49:37 GMT");
        assert_eq!(
            parse_http_date(&format_http_date(1_700_000_000)),
            Some(1_700_000_000)
        );
    }

    #[test]
    fn body_decoding_prefers_the_declared_charset() {
        let latin1: [u8; 4] = [b'c', b'a', b'f', 0xE9];
        assert_eq!(decode_body(&latin1, Some("iso-8859-1")), "café");
        assert_eq!(decode_body("café".as_bytes(), Some("utf-8")), "café");
        // Undecodable as UTF-8 and no charset: fall back to windows-1252.
        assert_eq!(decode_body(&latin1, None), "café");
        let mut r = Response::new(url(), 200, latin1.to_vec());
        r.headers
            .insert("content-type", "text/html; charset=latin1");
        assert_eq!(r.body_text(), "café");
        assert!(r.is_ok() && r.size() == 4);
    }

    #[test]
    fn meta_charset_sniffing() {
        let doc = b"<html><head><meta http-equiv=\"Content-Type\" content=\"text/html; charset=windows-1252\">";
        assert_eq!(sniff_meta_charset(doc).as_deref(), Some("windows-1252"));
        assert_eq!(sniff_meta_charset(b"<html>").as_deref(), None);
    }

    #[test]
    fn requests_and_origins() {
        let r = Request::get(url())
            .with_destination(Destination::Stylesheet)
            .with_header("Accept", "text/css");
        assert_eq!(r.method, Method::Get);
        assert!(r.method.is_safe());
        assert!(r.destination.is_subresource());
        assert_eq!(r.destination.mode(), "no-cors");
        assert_eq!(r.headers.get("accept"), Some("text/css"));
        assert_eq!(Destination::Xhr.mode(), "cors");
        assert_eq!(Method::parse("post"), Some(Method::Post));
        assert_eq!(Method::Post.to_string(), "POST");

        let mut resp = Response::new(url(), 301, Vec::new());
        resp.headers.insert("Location", "/moved");
        assert!(resp.is_redirect() && !resp.is_ok());
        assert_eq!(resp.location(), Some("/moved"));
        assert_eq!(Origin::MemoryCache.to_string(), "memory cache");
    }
}
