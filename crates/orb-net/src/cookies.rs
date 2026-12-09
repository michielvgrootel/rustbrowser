//! A cookie jar: RFC 6265 storage and matching, plus the `SameSite` rules from
//! RFC 6265bis that decide whether a cookie may ride along at all.
//!
//! The store is a plain `Vec` keyed by (domain, path, name): a profile holds a
//! few thousand cookies at most, and a linear scan beats hashing for the sizes
//! we actually see, while keeping the jar trivially serialisable for the
//! on-disk profile.

use crate::http::{format_http_date, parse_http_date};
use crate::url::Url;

/// `SameSite` attribute, defaulting to `Lax` like every modern browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SameSite {
    Strict,
    #[default]
    Lax,
    None,
}

impl SameSite {
    pub fn parse(raw: &str) -> SameSite {
        match raw.trim().to_ascii_lowercase().as_str() {
            "strict" => SameSite::Strict,
            "none" => SameSite::None,
            _ => SameSite::Lax,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            SameSite::Strict => "Strict",
            SameSite::Lax => "Lax",
            SameSite::None => "None",
        }
    }
}

/// One stored cookie. Times are unix seconds; `expires == None` is a session
/// cookie that dies with the browser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    /// Lowercase host or domain suffix; never a bracketed IPv6 literal.
    pub domain: String,
    pub path: String,
    pub expires: Option<u64>,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: SameSite,
    /// `Domain=` was absent, so only the exact host receives this cookie.
    pub host_only: bool,
    pub created: u64,
}

impl Cookie {
    /// Parse one `Set-Cookie` header against the URL that sent it
    /// (RFC 6265 §5.2). `from_http` is false for `document.cookie` writes.
    pub fn parse(url: &Url, header: &str, from_http: bool, now: u64) -> Option<Cookie> {
        let mut parts = header.split(';');
        let name_value = parts.next().unwrap_or("");
        let (name, value) = name_value.split_once('=')?;
        let name = name.trim().to_string();
        if name.is_empty() || !name.bytes().all(is_cookie_token_byte) {
            return None;
        }

        let host = url.host_str().to_ascii_lowercase();
        let mut c = Cookie {
            name,
            value: value.trim().to_string(),
            domain: host.clone(),
            path: default_path(&url.path),
            expires: None,
            secure: false,
            http_only: false,
            same_site: SameSite::default(),
            host_only: true,
            created: now,
        };

        for attr in parts {
            let (k, v) = match attr.split_once('=') {
                Some((k, v)) => (k.trim().to_ascii_lowercase(), v.trim()),
                None => (attr.trim().to_ascii_lowercase(), ""),
            };
            match k.as_str() {
                "domain" => {
                    let d = v.trim_start_matches('.').to_ascii_lowercase();
                    if d.is_empty() || !domain_matches(&host, &d) {
                        return None;
                    }
                    c.domain = d;
                    c.host_only = false;
                }
                "path" => {
                    c.path = if v.starts_with('/') && !v.is_empty() {
                        v.to_string()
                    } else {
                        "/".into()
                    };
                }
                "max-age" => match v.parse::<i64>() {
                    Ok(secs) if secs > 0 => c.expires = Some(now.saturating_add(secs as u64)),
                    Ok(_) => c.expires = Some(0), // expired immediately
                    Err(_) => {}
                },
                "expires" => {
                    if let Some(t) = parse_http_date(v) {
                        c.expires = Some(t);
                    }
                }
                "secure" => c.secure = true,
                "httponly" => c.http_only = true,
                "samesite" => c.same_site = SameSite::parse(v),
                _ => {} // unknown attributes are ignored
            }
        }

        // `SameSite=None` without `Secure` is refused outright.
        if c.same_site == SameSite::None && !c.secure {
            return None;
        }
        // A `Secure` cookie may not arrive over a plain HTTP connection.
        if from_http && c.secure && !url.is_secure() {
            return None;
        }
        // `__Secure-` and `__Host-` prefix rules.
        if c.name.starts_with("__Secure-") && !(c.secure && url.is_secure()) {
            return None;
        }
        if c.name.starts_with("__Host-")
            && !(c.secure && url.is_secure() && c.host_only && c.path == "/")
        {
            return None;
        }
        Some(c)
    }

    pub fn is_expired(&self, now: u64) -> bool {
        matches!(self.expires, Some(t) if t <= now)
    }

    pub fn ttl(&self, now: u64) -> Option<u64> {
        self.expires.map(|t| t.saturating_sub(now))
    }

    /// Domain, path, scheme and expiry only. `SameSite` is judged separately by
    /// [`Cookie::same_site_allows`] because it needs the top-level URL.
    pub fn matches(&self, url: &Url, now: u64) -> bool {
        if self.is_expired(now) || (self.secure && !url.is_secure()) {
            return false;
        }
        let host = url.host_str().to_ascii_lowercase();
        if self.host_only {
            if host != self.domain {
                return false;
            }
        } else if !domain_matches(&host, &self.domain) {
            return false;
        }
        path_matches(&url.path, &self.path)
    }

    /// RFC 6265bis §4.1.2.2: may this cookie ride along with `url`?
    ///
    /// * `top_level` is the URL of the tab — `None` when the request comes from
    ///   a script with no navigation context;
    /// * `is_top_level_get` marks a cross-site link click or form GET, which
    ///   `Lax` cookies are allowed to survive.
    pub fn same_site_allows(
        &self,
        url: &Url,
        top_level: Option<&Url>,
        is_top_level_get: bool,
    ) -> bool {
        let Some(top) = top_level else {
            return true;
        };
        if same_site(url.host_str(), top.host_str()) {
            return true;
        }
        match self.same_site {
            SameSite::Strict => false,
            // The caller only sets `is_top_level_get` for GETs, so `Lax` needs
            // no extra method check here.
            SameSite::Lax => is_top_level_get,
            SameSite::None => url.is_secure(),
        }
    }

    /// Render for a `Cookie:` request header.
    pub fn header_pair(&self) -> String {
        format!("{}={}", self.name, self.value)
    }

    /// Render as a `Set-Cookie` header, for importing and exporting profiles.
    ///
    /// A host-only cookie is written with no `Domain=` at all, because that absence is exactly how a
    /// server says *this host only* and the parser reads the mark from nothing else. Writing the host
    /// there instead would widen the cookie to every subdomain of itself on the way back in, and writing
    /// an empty one — which is what an address with no host has — would come back refused as a
    /// malformed attribute rather than read as the cookie it is.
    pub fn to_set_cookie(&self, now: u64) -> String {
        let mut s = format!("{}={}", self.name, self.value);
        if !self.host_only && !self.domain.is_empty() {
            s.push_str(&format!("; Domain={}", self.domain));
        }
        s.push_str(&format!("; Path={}", self.path));
        if let Some(t) = self.expires {
            s.push_str(&format!(
                "; Expires={}; Max-Age={}",
                format_http_date(t),
                t.saturating_sub(now)
            ));
        }
        if self.secure {
            s.push_str("; Secure");
        }
        if self.http_only {
            s.push_str("; HttpOnly");
        }
        s.push_str(&format!("; SameSite={}", self.same_site.as_str()));
        s
    }
}

/// Bytes allowed in a cookie name (RFC 6265 `token`, minus the separators a
/// header would confuse it with).
fn is_cookie_token_byte(b: u8) -> bool {
    b > 0x20
        && b != 0x7f
        && !matches!(
            b,
            b';' | b'='
                | b','
                | b'"'
                | b'('
                | b')'
                | b'<'
                | b'>'
                | b'@'
                | b'/'
                | b'['
                | b']'
                | b'?'
                | b'{'
                | b'}'
        )
}

/// RFC 6265 §5.1.3: exact match, or the host is a subdomain of the cookie
/// domain — and never between two IP addresses.
pub fn domain_matches(host: &str, domain: &str) -> bool {
    if host == domain {
        return true;
    }
    if host.contains(':') || domain.contains(':') || host.parse::<std::net::Ipv4Addr>().is_ok() {
        return false;
    }
    match host.strip_suffix(&format!(".{domain}")) {
        Some(prefix) => !prefix.is_empty() && !prefix.contains('.'),
        None => false,
    }
}

/// RFC 6265 §5.1.4: equal, or the cookie path is a path-prefix of the request.
pub fn path_matches(request_path: &str, cookie_path: &str) -> bool {
    if cookie_path == "/" || request_path == cookie_path {
        return true;
    }
    match request_path.strip_prefix(cookie_path) {
        Some(rest) => rest.starts_with('/'),
        None => false,
    }
}

/// RFC 6265 §5.1.4: the directory of the document path.
pub fn default_path(url_path: &str) -> String {
    match url_path.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(i) => url_path[..=i].to_string(),
    }
}

/// Sites are compared on the registrable domain, not the exact host:
/// `www.example.com` and `cdn.example.com` are same-site.
pub fn same_site(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim_end_matches('.'), b.trim_end_matches('.'));
    a == b || registrable_domain(a) == registrable_domain(b)
}

/// `a.b.example.co.uk` -> `example.co.uk`. Full public-suffix data is not
/// compiled in; a two-letter final label is taken as the `co.uk` shape and
/// pulls one extra label, which covers the common cases without a 200 kB list.
pub fn registrable_domain(host: &str) -> String {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || host.contains(':') || host.parse::<std::net::Ipv4Addr>().is_ok() {
        return host;
    }
    let labels: Vec<&str> = host.rsplit('.').collect();
    if labels.len() <= 2 {
        return host;
    }
    let take = if labels[0].len() == 2 { 3 } else { 2 };
    labels[..take]
        .iter()
        .rev()
        .copied()
        .collect::<Vec<_>>()
        .join(".")
}

/// The jar: everything the browser knows about a user's cookies.
#[derive(Clone, Debug, Default)]
pub struct Jar {
    cookies: Vec<Cookie>,
}

impl Jar {
    pub fn new() -> Jar {
        Jar::default()
    }

    pub fn len(&self) -> usize {
        self.cookies.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cookies.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Cookie> {
        self.cookies.iter()
    }

    /// Store one `Set-Cookie` header, replacing any cookie with the same
    /// (domain, path, name) triple. Returns `None` when the header was rejected.
    pub fn set_from_response(
        &mut self,
        url: &Url,
        header: &str,
        from_http: bool,
        now: u64,
    ) -> Option<Cookie> {
        let c = Cookie::parse(url, header, from_http, now)?;
        // Scripts may not overwrite an `HttpOnly` cookie of the same name.
        if !from_http
            && self.cookies.iter().any(|old| {
                old.name == c.name && old.domain == c.domain && old.path == c.path && old.http_only
            })
        {
            return None;
        }
        if c.is_expired(now) {
            self.remove(&c.domain, &c.path, &c.name);
            return Some(c);
        }
        match self
            .cookies
            .iter_mut()
            .find(|old| old.name == c.name && old.domain == c.domain && old.path == c.path)
        {
            Some(existing) => *existing = c.clone(),
            None => self.cookies.push(c.clone()),
        }
        Some(c)
    }

    /// Cookies to attach to a request, longest path first so the most specific
    /// value wins, then oldest first (RFC 6265 §5.4).
    pub fn cookies_for(
        &self,
        url: &Url,
        top_level: Option<&Url>,
        is_top_level_get: bool,
        now: u64,
    ) -> Vec<&Cookie> {
        let mut out: Vec<&Cookie> = self
            .cookies
            .iter()
            .filter(|c| c.matches(url, now) && c.same_site_allows(url, top_level, is_top_level_get))
            .collect();
        out.sort_by(|a, b| {
            b.path
                .len()
                .cmp(&a.path.len())
                .then(a.created.cmp(&b.created))
        });
        out
    }

    /// The `Cookie:` header value, or `None` when nothing would be sent.
    pub fn header_value(
        &self,
        url: &Url,
        top_level: Option<&Url>,
        is_top_level_get: bool,
        now: u64,
    ) -> Option<String> {
        let list = self.cookies_for(url, top_level, is_top_level_get, now);
        if list.is_empty() {
            return None;
        }
        let mut s = String::new();
        for (i, c) in list.iter().enumerate() {
            if i > 0 {
                s.push_str("; ");
            }
            s.push_str(&c.header_pair());
        }
        Some(s)
    }

    /// The most specific cookie visible to `document.cookie` / a form fill.
    pub fn get(&self, url: &Url, name: &str, now: u64) -> Option<&Cookie> {
        self.cookies
            .iter()
            .filter(|c| c.matches(url, now) && c.name == name)
            .max_by_key(|c| c.path.len())
    }

    pub fn remove(&mut self, domain: &str, path: &str, name: &str) -> usize {
        let before = self.cookies.len();
        self.cookies
            .retain(|c| !(c.domain == domain && c.path == path && c.name == name));
        before - self.cookies.len()
    }

    /// Drop every cookie whose domain is `host` or a subdomain of it — the
    /// "remove data for this site" button. Callers pass the registrable domain
    /// (`example.com`), which also catches host-only `www.example.com` cookies.
    pub fn clear_site(&mut self, host: &str) -> usize {
        let host = host.to_ascii_lowercase();
        let before = self.cookies.len();
        self.cookies.retain(|c| !domain_matches(&c.domain, &host));
        before - self.cookies.len()
    }

    pub fn clear(&mut self) {
        self.cookies.clear();
    }

    /// Delete everything past its expiry; called by the periodic cleanup task.
    pub fn expire_old(&mut self, now: u64) -> usize {
        let before = self.cookies.len();
        self.cookies.retain(|c| !c.is_expired(now));
        before - self.cookies.len()
    }

    /// `Set-Cookie` lines for the persistent cookies, to write to the profile;
    /// session cookies are deliberately not survived.
    pub fn export(&self, now: u64) -> Vec<String> {
        self.cookies
            .iter()
            .filter(|c| c.expires.is_some())
            .map(|c| c.to_set_cookie(now))
            .collect()
    }

    /// Inverse of [`Jar::export`], replaying lines as if they had just arrived. How many of them came
    /// in is the answer: a profile written across several sites is read whole by a run pointed at one
    /// of them, and the lines that belong elsewhere are refused for that reason rather than being
    /// broken — a difference worth having when the reader is trying to tell "this profile is not for
    /// this site" from "this profile was written wrong".
    pub fn load(&mut self, url: &Url, lines: &[String], now: u64) -> usize {
        lines
            .iter()
            .filter(|line| self.set_from_response(url, line, true, now).is_some())
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_700_000_000;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    fn jar_with(url: &Url, headers: &[&str]) -> Jar {
        let mut j = Jar::new();
        for h in headers {
            j.set_from_response(url, h, true, NOW);
        }
        j
    }

    #[test]
    fn attributes_are_parsed() {
        let url = u("https://www.example.com/docs/page.html");
        let c = Cookie::parse(
            &url,
            "id=a3fWa; Expires=Wed, 21 Oct 2015 07:28:00 GMT; Domain=example.com; Path=/docs; Secure; HttpOnly; SameSite=Strict",
            true,
            NOW,
        )
        .unwrap();
        assert_eq!(c.name, "id");
        assert_eq!(c.value, "a3fWa");
        assert_eq!(c.domain, "example.com");
        assert_eq!(c.path, "/docs");
        assert_eq!(c.expires, Some(1_445_412_480));
        assert!(c.secure && c.http_only);
        assert_eq!(c.same_site, SameSite::Strict);
        assert!(!c.host_only);
    }

    #[test]
    fn defaults_come_from_the_url() {
        let url = u("https://example.com/a/b/c.html");
        let c = Cookie::parse(&url, "sid=1", true, NOW).unwrap();
        assert_eq!(c.domain, "example.com");
        assert_eq!(c.path, "/a/b/");
        assert!(c.host_only);
        assert_eq!(c.expires, None);
        assert_eq!(c.same_site, SameSite::Lax);
        assert_eq!(c.header_pair(), "sid=1");
    }

    #[test]
    fn domain_scope_is_enforced() {
        let set_at = u("https://www.example.com/");
        // A host-only cookie stays on the exact host.
        let jar = jar_with(&set_at, &["sid=1"]);
        assert!(jar
            .get(&u("https://www.example.com/"), "sid", NOW)
            .is_some());
        assert!(jar
            .get(&u("https://sub.example.com/"), "sid", NOW)
            .is_none());

        // `Domain=` widens it to subdomains but never to a different site.
        let jar = jar_with(&set_at, &["sid=1; Domain=example.com"]);
        assert!(jar
            .get(&u("https://cdn.example.com/"), "sid", NOW)
            .is_some());
        assert!(jar
            .get(&u("https://example.com.evil.test/"), "sid", NOW)
            .is_none());

        // Setting a domain the sender is not inside is rejected.
        assert!(Cookie::parse(&set_at, "x=1; Domain=other.test", true, NOW).is_none());
        assert!(Cookie::parse(&set_at, "x=1; Domain=.www.example.com", true, NOW).is_some());
        assert!(Cookie::parse(&set_at, "=nope", true, NOW).is_none());
    }

    #[test]
    fn path_scope_and_ordering() {
        let url = u("https://example.com/docs/guide/intro.html");
        let mut jar = Jar::new();
        jar.set_from_response(&url, "broad=1; Path=/", true, NOW);
        jar.set_from_response(&url, "narrow=2; Path=/docs/guide", true, NOW);
        jar.set_from_response(&u("https://example.com/"), "other=3; Path=/", true, NOW);
        assert_eq!(
            jar.header_value(&u("https://example.com/docs/guide/x"), None, false, NOW)
                .unwrap(),
            "narrow=2; broad=1; other=3"
        );
        assert_eq!(
            jar.header_value(&u("https://example.com/other"), None, false, NOW)
                .unwrap(),
            "broad=1; other=3"
        );
        assert!(jar
            .header_value(&u("https://other.test/"), None, false, NOW)
            .is_none());
    }

    #[test]
    fn expiry_via_max_age_and_zero_deletes() {
        let url = u("https://example.com/");
        let mut jar = jar_with(&url, &["a=1; Max-Age=60", "b=2"]);
        assert_eq!(jar.get(&url, "a", NOW).unwrap().ttl(NOW), Some(60));
        assert!(jar.get(&url, "a", NOW + 61).is_none());
        // The session cookie outlives it; only a real clock clears it.
        assert!(jar.get(&url, "b", NOW + 10_000).is_some());
        assert_eq!(jar.expire_old(NOW + 10_000), 1);
        jar.set_from_response(&url, "b=; Max-Age=0", true, NOW);
        assert!(jar.get(&url, "b", NOW).is_none());
    }

    #[test]
    fn secure_and_prefix_rules() {
        let plain = u("http://example.com/");
        let tls = u("https://example.com/");
        assert!(Cookie::parse(&plain, "s=1; Secure", true, NOW).is_none());
        assert!(Cookie::parse(&tls, "s=1; Secure", true, NOW).is_some());
        let jar = jar_with(&tls, &["s=1; Secure"]);
        assert!(jar.get(&plain, "s", NOW).is_none());

        // `SameSite=None` needs `Secure`; the host prefixes need TLS.
        assert!(Cookie::parse(&tls, "n=1; SameSite=None", true, NOW).is_none());
        assert_eq!(
            Cookie::parse(&tls, "n=1; SameSite=None; Secure", true, NOW)
                .unwrap()
                .same_site,
            SameSite::None
        );
        assert!(Cookie::parse(&tls, "__Host-h=1; Path=/; Secure", true, NOW).is_some());
        assert!(Cookie::parse(&tls, "__Host-h=1; Path=/x; Secure", true, NOW).is_none());
        assert!(Cookie::parse(&plain, "__Secure-s=1", false, NOW).is_none());
    }

    #[test]
    fn same_site_gates_cross_site_requests() {
        let top = u("https://news.test/story");
        let ad = u("https://tracker.test/ad");
        let cases = [
            ("SameSite=Strict", false, false),
            ("SameSite=Lax", true, false),
            ("SameSite=None; Secure", true, true),
        ];
        for (attr, expect_top_get, expect_sub) in cases {
            let jar = jar_with(&ad, &[&format!("t=1; {attr}")]);
            assert_eq!(
                jar.header_value(&ad, Some(&top), true, NOW).is_some(),
                expect_top_get,
                "{attr} as a top-level GET"
            );
            assert_eq!(
                jar.header_value(&ad, Some(&top), false, NOW).is_some(),
                expect_sub,
                "{attr} as a subresource"
            );
        }
        // Same-site always rides along, and so does an unknown context.
        assert!(jar_with(&ad, &["t=1; SameSite=Strict"])
            .header_value(&ad, Some(&ad), false, NOW)
            .is_some());
        assert!(jar_with(&ad, &["t=1; SameSite=Strict"])
            .header_value(&ad, None, false, NOW)
            .is_some());
    }

    #[test]
    fn scripts_cannot_touch_httponly() {
        let url = u("https://example.com/");
        let mut jar = jar_with(&url, &["sid=server; HttpOnly"]);
        assert!(jar
            .set_from_response(&url, "sid=script", false, NOW)
            .is_none());
        assert_eq!(jar.get(&url, "sid", NOW).unwrap().value, "server");
        // The server may still replace its own cookie.
        jar.set_from_response(&url, "sid=server2; HttpOnly", true, NOW);
        assert_eq!(jar.get(&url, "sid", NOW).unwrap().value, "server2");
    }

    #[test]
    fn export_round_trip_and_site_cleanup() {
        let url = u("https://www.example.com/");
        let mut jar = jar_with(
            &url,
            &[
                "a=1; Max-Age=3600",
                "b=2; Max-Age=3600; Domain=example.com",
                "session=3",
            ],
        );
        jar.set_from_response(&u("https://other.test/"), "z=9; Max-Age=3600", true, NOW);
        let saved = jar.export(NOW);
        assert_eq!(saved.len(), 3, "session cookies are not persisted");

        // A host-only cookie is exported without naming its site, so which line belongs to which origin
        // is what the caller knows and the file does not say: `z` came from `other.test`.
        let ours: Vec<String> = saved
            .iter()
            .filter(|l| !l.starts_with("z="))
            .cloned()
            .collect();
        let theirs: Vec<String> = saved
            .iter()
            .filter(|l| l.starts_with("z="))
            .cloned()
            .collect();
        let mut restored = Jar::new();
        assert_eq!(
            restored.load(&url, &ours, NOW),
            ours.len(),
            "every line written for this site came back"
        );
        assert_eq!(
            restored.load(&u("https://other.test/"), &theirs, NOW),
            1,
            "and so did the one written for the other"
        );
        assert_eq!(restored.len(), 3);
        assert_eq!(restored.get(&url, "a", NOW).unwrap().value, "1");
        // The two shapes of cookie come back as the two shapes they went out as: the absence of a
        // `Domain=` is the whole of what "this host only" means, and a profile that wrote the host in
        // its place would hand the cookie to every subdomain of it on the way back.
        assert!(restored.get(&url, "a", NOW).unwrap().host_only);
        assert!(!restored.get(&url, "b", NOW).unwrap().host_only);
        assert_eq!(
            restored
                .get(&u("https://cdn.example.com/"), "b", NOW)
                .unwrap()
                .value,
            "2"
        );

        // An address with no host at all — a page read off the disk — round-trips too, there being no
        // `Domain=` for it to write and none for it to be refused by.
        let file = u("file:///home/reader/page.html");
        let mut local = Jar::new();
        local.set_from_response(&file, "seen=1; Path=/; Max-Age=600", true, NOW);
        let mut again = Jar::new();
        assert_eq!(
            again.load(&file, &local.export(NOW), NOW),
            1,
            "a line off a disk page is taken as any other"
        );
        assert_eq!(
            again.get(&file, "seen", NOW).map(|c| c.value.clone()),
            Some("1".to_string())
        );

        // A profile kept across several sites is read whole by a run at one of them: the count says which
        // lines landed and which were refused for belonging elsewhere, which is the difference between a
        // profile that does not apply here and a profile that was written wrong.
        let mixed = vec![
            "x=1; Domain=other.test; Path=/".to_string(),
            "y=2; Path=/".to_string(),
        ];
        let mut partial = Jar::new();
        assert_eq!(
            partial.load(&url, &mixed, NOW),
            1,
            "one of the two lines is for this site"
        );
        assert_eq!(partial.len(), 1);

        // Site-wide clearing takes host-only, domain-wide and session cookies.
        assert_eq!(jar.clear_site("example.com"), 3);
        assert_eq!(jar.len(), 1);
        assert_eq!(jar.iter().next().unwrap().domain, "other.test");
        jar.clear();
        assert!(jar.is_empty());
    }

    #[test]
    fn matching_helpers() {
        assert!(domain_matches("a.example.com", "example.com"));
        assert!(!domain_matches("a.b.example.com", "example.com"));
        assert!(!domain_matches("127.0.0.1", "0.1"));
        assert!(path_matches("/docs/a", "/docs"));
        assert!(!path_matches("/docsx", "/docs"));
        assert_eq!(default_path("/a/b"), "/a/");
        assert_eq!(default_path("/a"), "/");
        assert_eq!(registrable_domain("a.b.example.co.uk"), "example.co.uk");
        assert_eq!(registrable_domain("www.example.com"), "example.com");
        assert!(same_site("www.example.com", "cdn.example.com"));
        assert!(!same_site("example.com", "other.test"));
    }
}
