//! The HTTP cache: RFC 9111 storage, freshness and invalidation.
//!
//! Entries are keyed on the URL without its fragment, and one URL can hold
//! several variants when the response carried `Vary` — each variant remembers
//! the request header values it was stored under and is only served to a
//! request that repeats them.
//!
//! This is a *private* cache: `private` responses are storable, while
//! `no-store`, uncacheable methods and uncacheable statuses are not.

use std::collections::HashMap;
use std::sync::Arc;

use crate::http::{now_unix, split_list, Headers, Method, Request, Response};
use crate::url::Url;

/// Statuses RFC 9110 §9.3.1 lets a cache reuse without explicit freshness.
pub fn is_cacheable_status(status: u16) -> bool {
    matches!(
        status,
        200 | 203 | 204 | 206 | 300 | 301 | 302 | 304 | 404 | 405 | 410 | 414 | 501
    )
}

/// Only these methods may be stored; the rest must bypass the cache entirely
/// (RFC 9111 §4.3.3).
pub fn is_cacheable_method(method: Method) -> bool {
    matches!(method, Method::Get | Method::Head)
}

/// The host of a cache key — `https://example.com:8443/x` → `example.com`,
/// port stripped — so whole hosts can be invalidated at once.
fn key_host(key: &str) -> &str {
    let rest = key.split_once("://").map(|(_, r)| r).unwrap_or(key);
    let rest = rest.split_once('@').map(|(_, r)| r).unwrap_or(rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // Bracketed IPv6 literals keep their brackets and lose only the port.
    match authority.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty() => host,
        _ => authority,
    }
}

/// One stored response plus the bookkeeping freshness decisions need.
#[derive(Clone, Debug)]
pub struct CacheEntry {
    /// The URL the response came from, for the devtools panel.
    pub url: Url,
    /// Cache key: that URL serialised without its fragment.
    pub key: String,
    /// `GET` and `HEAD` bodies are not interchangeable, so they are stored
    /// apart even though both are cacheable.
    pub method: Method,
    pub status: u16,
    pub headers: Headers,
    pub body: Arc<Vec<u8>>,
    /// `Vary` field names with the request values they were stored against.
    pub vary: Vec<(String, Option<String>)>,
    /// Wall clock when we stored it — the `age` baseline.
    pub stored_at: u64,
    /// Age the origin already reported in `Age`.
    pub age_at_store: u64,
    /// Set once a conditional request confirmed the body is still current.
    pub validated_at: Option<u64>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    /// Bytes charged against the cache budget.
    pub bytes: usize,
}

impl CacheEntry {
    /// Build an entry from a live exchange, or `None` when it must not be
    /// stored.
    pub fn from_response(req: &Request, res: &Response, now: u64) -> Option<CacheEntry> {
        if !is_cacheable_method(req.method) || !is_cacheable_status(res.status) {
            return None;
        }
        let cc = res.cache_control();
        if cc.no_store {
            return None;
        }
        // RFC 9111 §3: a response to a request carrying `Authorization` stays
        // out of the cache unless the origin explicitly allows it.
        if req.headers.contains("authorization")
            && !(cc.public || cc.must_revalidate || cc.is_shared_cacheable())
        {
            return None;
        }
        // A redirect without a target would be useless to replay.
        if res.is_redirect() && res.location().is_none() {
            return None;
        }

        let vary = match res.header("vary") {
            // `Vary: *` means the response is never reusable.
            Some(raw) if split_list(raw).iter().any(|f| f == "*") => return None,
            Some(raw) => split_list(raw)
                .into_iter()
                .map(|name| {
                    let name = name.to_ascii_lowercase();
                    let value = req.headers.get(&name).map(|v| v.to_string());
                    (name, value)
                })
                .collect(),
            None => Vec::new(),
        };

        let age_at_store = res
            .header("age")
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0);

        // `Set-Cookie` is credited to the jar on the way in and must not ride
        // along with the stored copy: replaying it on a hit would renew or
        // resurrect a session the page has since ended.
        let mut headers = res.headers.clone();
        headers.remove("set-cookie");
        let body = Arc::new(res.body.clone());
        let bytes = body.len() + headers.wire_len();

        Some(CacheEntry {
            url: res.url.clone(),
            key: res.url.without_fragment(),
            method: req.method,
            status: res.status,
            headers,
            body,
            vary,
            stored_at: now,
            age_at_store,
            validated_at: None,
            etag: res.header("etag").map(|s| s.to_string()),
            last_modified: res.header("last-modified").map(|s| s.to_string()),
            bytes,
        })
    }

    /// Current age: time since storage plus whatever the origin already
    /// reported (RFC 9111 §4.2.3, without the response-stall correction).
    pub fn age(&self, now: u64) -> u64 {
        let base = self.validated_at.unwrap_or(self.stored_at);
        self.age_at_store.saturating_add(now.saturating_sub(base))
    }

    /// Seconds this entry stays fresh: `max-age` wins, else the RFC 9111 §4.2.2
    /// heuristic of a tenth of the time between `Last-Modified` and `Date`.
    pub fn fresh_lifetime(&self) -> u64 {
        let parse = |name: &str| crate::http::parse_http_date(self.headers.get(name).unwrap_or(""));
        let date = parse("date").unwrap_or(self.stored_at);
        self.headers
            .cache_control()
            .fresh_lifetime(Some(date), parse("last-modified"))
    }

    pub fn is_fresh(&self, now: u64) -> bool {
        // `no-cache` means "revalidate before every reuse". `must-revalidate`
        // only forbids *stale* reuse, which the grace check in
        // `HttpCache::lookup_at` already honours.
        !self.headers.cache_control().no_cache && self.age(now) < self.fresh_lifetime()
    }

    /// End of the `stale-while-revalidate` / `stale-if-error` grace period.
    pub fn stale_until(&self) -> Option<u64> {
        let cc = self.headers.cache_control();
        let grace = cc
            .stale_while_revalidate
            .into_iter()
            .chain(cc.stale_if_error)
            .max()?;
        let end = self
            .validated_at
            .unwrap_or(self.stored_at)
            .saturating_add(self.fresh_lifetime());
        Some(end.saturating_add(grace))
    }

    /// End of the `stale-if-error`-only grace period. Kept apart from
    /// [`CacheEntry::stale_until`] because covering for a dead origin needs
    /// narrower permission than serving while a refetch is already running.
    pub fn stale_if_error_until(&self) -> Option<u64> {
        let grace = self.headers.cache_control().stale_if_error?;
        let end = self
            .validated_at
            .unwrap_or(self.stored_at)
            .saturating_add(self.fresh_lifetime());
        Some(end.saturating_add(grace))
    }

    /// Serve this entry to `req`? Same URL and the same value for every header
    /// the response varied on.
    pub fn matches(&self, req: &Request) -> bool {
        self.method == req.method
            && self.key == req.url.without_fragment()
            && self
                .vary
                .iter()
                .all(|(name, stored)| req.headers.get(name) == stored.as_deref())
    }

    /// Attach the conditional-request headers that revalidate this entry.
    pub fn conditional_headers(&self, h: &mut Headers) {
        if let Some(e) = &self.etag {
            h.insert("if-none-match", e);
        }
        if let Some(m) = &self.last_modified {
            h.insert("if-modified-since", m);
        }
    }

    /// Refresh the metadata after a `304`, keeping the body we already hold.
    pub fn revalidate_with(&mut self, res: &Response, now: u64) {
        if !res.is_not_modified() {
            self.status = res.status;
        }
        self.headers = merge_304(&self.headers, &res.headers);
        // Same reason as in `from_response`: the jar owns cookies, not the cache.
        self.headers.remove("set-cookie");
        self.stored_at = now;
        self.validated_at = Some(now);
        self.age_at_store = 0;
        self.etag = self
            .headers
            .get("etag")
            .map(|s| s.to_string())
            .or(self.etag.take());
        self.last_modified = self
            .headers
            .get("last-modified")
            .map(|s| s.to_string())
            .or(self.last_modified.take());
    }
}

/// RFC 9111 §4.3.4: a `304` header block replaces the stored fields it repeats
/// and leaves the rest alone.
pub fn merge_304(stored: &Headers, fresh: &Headers) -> Headers {
    let mut out = stored.clone();
    for (name, value) in fresh.iter() {
        out.insert(name, value);
    }
    out
}

/// What the caller should do about a cache hit.
#[derive(Clone, Debug)]
pub enum CacheAction {
    /// Serve straight from the cache.
    Hit(CacheEntry),
    /// Serve a stale copy, optionally kicking off a background revalidation.
    Stale { entry: CacheEntry, revalidate: bool },
    /// Nothing usable: go to the network.
    Miss,
}

impl CacheAction {
    pub fn entry(&self) -> Option<&CacheEntry> {
        match self {
            CacheAction::Hit(e) => Some(e),
            CacheAction::Stale { entry, .. } => Some(entry),
            CacheAction::Miss => None,
        }
    }

    pub fn is_hit(&self) -> bool {
        matches!(self, CacheAction::Hit(_))
    }
}

/// In-memory HTTP cache with a byte budget.
///
/// `lookup` and `store` take an explicit clock so the freshness rules can be
/// tested without sleeping; the `_at`-less wrappers read the wall clock.
#[derive(Clone, Debug, Default)]
pub struct HttpCache {
    variants: HashMap<String, Vec<CacheEntry>>,
    bytes: usize,
    max_bytes: usize,
}

/// 32 MB of bodies — enough for a session's worth of CSS, JS and images.
pub const DEFAULT_BUDGET: usize = 32 << 20;

impl HttpCache {
    pub fn new(max_bytes: usize) -> HttpCache {
        HttpCache {
            variants: HashMap::new(),
            bytes: 0,
            max_bytes: max_bytes.max(1),
        }
    }

    pub fn len(&self) -> usize {
        self.variants.values().map(|v| v.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.variants.is_empty()
    }

    /// Body plus header bytes currently held.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    /// Find a usable entry for `req` at `now`.
    pub fn lookup_at(&self, req: &Request, now: u64) -> CacheAction {
        if !is_cacheable_method(req.method) {
            return CacheAction::Miss;
        }
        let Some(entries) = self.variants.get(&req.url.without_fragment()) else {
            return CacheAction::Miss;
        };
        let Some(entry) = entries.iter().find(|e| e.matches(req)) else {
            return CacheAction::Miss;
        };
        if entry.is_fresh(now) {
            return CacheAction::Hit(entry.clone());
        }
        // A stale copy may still be served inside the grace window the origin
        // asked for, unless it insisted on revalidation.
        let cc = entry.headers.cache_control();
        let grace = if cc.must_revalidate {
            None
        } else {
            entry.stale_until()
        };
        if grace.is_some_and(|until| now < until) {
            return CacheAction::Stale {
                entry: entry.clone(),
                revalidate: true,
            };
        }
        // `no-cache` and `must-revalidate` mean "ask first", not "throw the body
        // away": handing back the validators is what turns the next exchange
        // into a `304` instead of a full re-download.
        if (cc.no_cache || cc.must_revalidate)
            && (entry.etag.is_some() || entry.last_modified.is_some())
        {
            return CacheAction::Stale {
                entry: entry.clone(),
                revalidate: true,
            };
        }
        CacheAction::Miss
    }

    /// [`HttpCache::lookup_at`] against the wall clock.
    pub fn lookup(&self, req: &Request) -> CacheAction {
        self.lookup_at(req, now_unix())
    }

    /// Store a network response, replacing the variant it is a newer copy of.
    /// Returns `None` when the exchange was uncacheable.
    pub fn store_at(&mut self, req: &Request, res: &Response, now: u64) -> Option<CacheEntry> {
        let entry = CacheEntry::from_response(req, res, now)?;
        // `no-cache` still gets stored — it just has to be revalidated, which
        // `is_fresh` already refuses.
        self.evict_to_make_room(entry.bytes);
        let list = self.variants.entry(entry.key.clone()).or_default();
        match list
            .iter_mut()
            .find(|e| e.method == entry.method && e.vary == entry.vary)
        {
            Some(old) => {
                self.bytes = self.bytes.saturating_sub(old.bytes);
                *old = entry.clone();
            }
            None => {
                self.bytes += entry.bytes;
                list.push(entry.clone());
            }
        }
        Some(entry)
    }

    /// [`HttpCache::store_at`] against the wall clock.
    pub fn store(&mut self, req: &Request, res: &Response) -> Option<CacheEntry> {
        self.store_at(req, res, now_unix())
    }

    /// The path the fetcher calls for every exchange: unsafe methods purge the
    /// URL (RFC 9111 §4.4), everything else is offered to the cache.
    pub fn record_at(&mut self, req: &Request, res: &Response, now: u64) -> Option<CacheEntry> {
        if !req.method.is_safe() {
            self.invalidate_url_at(&req.url);
            return None;
        }
        self.store_at(req, res, now)
    }

    pub fn record(&mut self, req: &Request, res: &Response) -> Option<CacheEntry> {
        self.record_at(req, res, now_unix())
    }

    /// Fold a `304` into the entry we revalidated, keeping its body. A `200`
    /// instead means the validators failed, so the new body is stored.
    pub fn update_validated_at(
        &mut self,
        req: &Request,
        res: &Response,
        now: u64,
    ) -> Option<CacheEntry> {
        if !res.is_not_modified() {
            return self.store_at(req, res, now);
        }
        let key = req.url.without_fragment();
        let list = self.variants.get_mut(&key)?;
        let entry = list.iter_mut().find(|e| e.matches(req))?;
        self.bytes = self.bytes.saturating_sub(entry.bytes);
        entry.revalidate_with(res, now);
        entry.bytes = entry.body.len() + entry.headers.wire_len();
        self.bytes += entry.bytes;
        Some(entry.clone())
    }

    pub fn update_validated(&mut self, req: &Request, res: &Response) -> Option<CacheEntry> {
        self.update_validated_at(req, res, now_unix())
    }

    /// Drop every variant of `url` — a reload, a form post, or a page that
    /// changed the resource. Returns how many entries went.
    pub fn invalidate_url_at(&mut self, url: &Url) -> usize {
        let key = url.without_fragment();
        match self.variants.remove(&key) {
            Some(list) => {
                self.bytes = self
                    .bytes
                    .saturating_sub(list.iter().map(|e| e.bytes).sum::<usize>());
                list.len()
            }
            None => 0,
        }
    }

    pub fn invalidate_url(&mut self, url: &Url) -> usize {
        self.invalidate_url_at(url)
    }

    /// Forget everything for `host` and its subdomains — a certificate that
    /// stopped validating, or the user clearing site data.
    pub fn invalidate_host(&mut self, host: &str) -> usize {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        let suffix = format!(".{host}");
        let keys: Vec<String> = self
            .variants
            .keys()
            .filter(|k| {
                let h = key_host(k);
                h == host || h.ends_with(&suffix)
            })
            .cloned()
            .collect();
        keys.iter()
            .map(|k| {
                let list = self.variants.remove(k).unwrap_or_default();
                self.bytes = self
                    .bytes
                    .saturating_sub(list.iter().map(|e| e.bytes).sum::<usize>());
                list.len()
            })
            .sum()
    }

    /// Free entries that are past both their freshness and any grace period;
    /// these can never be served again without a round trip.
    pub fn purge_expired(&mut self, now: u64) -> usize {
        let mut removed = 0;
        for list in self.variants.values_mut() {
            let before = list.len();
            list.retain(|e| e.is_fresh(now) || e.stale_until().is_some_and(|until| now < until));
            removed += before - list.len();
        }
        self.variants.retain(|_, list| !list.is_empty());
        self.bytes = self.variants.values().flatten().map(|e| e.bytes).sum();
        removed
    }

    pub fn clear(&mut self) {
        self.variants.clear();
        self.bytes = 0;
    }

    /// Iterate every stored entry, for the devtools cache viewer.
    pub fn iter(&self) -> impl Iterator<Item = &CacheEntry> {
        self.variants.values().flatten()
    }

    /// Evict the oldest entries until `need` bytes fit (a plain LRU on
    /// `stored_at`, which is good enough next to real freshness rules).
    fn evict_to_make_room(&mut self, need: usize) {
        if self.bytes.saturating_add(need) <= self.max_bytes {
            return;
        }
        while self.bytes.saturating_add(need) > self.max_bytes {
            let oldest = self
                .iter()
                .min_by_key(|e| e.validated_at.unwrap_or(e.stored_at))
                .map(|e| (e.key.clone(), e.method, e.vary.clone(), e.bytes));
            let Some((key, method, vary, bytes)) = oldest else {
                break;
            };
            if let Some(list) = self.variants.get_mut(&key) {
                list.retain(|e| !(e.method == method && e.vary == vary));
                if list.is_empty() {
                    self.variants.remove(&key);
                }
            }
            self.bytes = self.bytes.saturating_sub(bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::format_http_date;

    const NOW: u64 = 1_800_000_000;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    fn get(s: &str) -> Request {
        Request::get(u(s))
    }

    fn response(url: &str, status: u16, body: &str, headers: &[(&str, &str)]) -> Response {
        let mut r = Response::new(u(url), status, body.as_bytes().to_vec());
        for (k, v) in headers {
            r.headers.insert(k, v);
        }
        r
    }

    #[test]
    fn fresh_hits_until_max_age_expires() {
        let url = "https://example.com/app.css";
        let req = get(url);
        let res = response(url, 200, "body{}", &[("cache-control", "max-age=60")]);
        let mut cache = HttpCache::new(DEFAULT_BUDGET);
        assert!(matches!(cache.lookup_at(&req, NOW), CacheAction::Miss));
        let entry = cache.store_at(&req, &res, NOW).unwrap();
        assert_eq!(entry.key, url);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.bytes(), entry.bytes);

        let hit = cache.lookup_at(&req, NOW + 59);
        assert!(hit.is_hit());
        assert_eq!(hit.entry().unwrap().body.as_slice(), b"body{}");
        assert!(matches!(cache.lookup_at(&req, NOW + 60), CacheAction::Miss));
        // The fragment is not part of the key.
        let frag = get("https://example.com/app.css#section");
        assert!(cache.lookup_at(&frag, NOW + 10).is_hit());
    }

    #[test]
    fn uncacheable_exchanges_are_not_stored() {
        let url = "https://example.com/x";
        let req = get(url);
        let mut cache = HttpCache::new(DEFAULT_BUDGET);
        let fresh = response(url, 200, "x", &[("cache-control", "max-age=100")]);

        let no_store = response(url, 200, "x", &[("cache-control", "no-store")]);
        assert!(cache.store_at(&req, &no_store, NOW).is_none());
        let server_error = response(url, 500, "x", &[("cache-control", "max-age=100")]);
        assert!(cache.store_at(&req, &server_error, NOW).is_none());
        let post = Request::post(u(url), b"a=b".to_vec(), "application/x-www-form-urlencoded");
        assert!(cache.store_at(&post, &fresh, NOW).is_none());
        let varies = response(
            url,
            200,
            "x",
            &[("cache-control", "max-age=100"), ("vary", "*")],
        );
        assert!(cache.store_at(&req, &varies, NOW).is_none());

        // `Authorization` needs an explicit invitation.
        let auth = get(url).with_header("authorization", "Bearer t");
        assert!(cache.store_at(&auth, &fresh, NOW).is_none());
        let public = response(url, 200, "x", &[("cache-control", "max-age=100, public")]);
        assert!(cache.store_at(&auth, &public, NOW).is_some());
    }

    #[test]
    fn heuristic_freshness_uses_the_last_modified_gap() {
        let url = "https://example.com/page.html";
        let req = get(url);
        let res = response(
            url,
            200,
            "<p>hi",
            &[
                ("date", &format_http_date(NOW)),
                ("last-modified", &format_http_date(NOW - 1000)),
            ],
        );
        let mut cache = HttpCache::new(DEFAULT_BUDGET);
        let entry = cache.store_at(&req, &res, NOW).unwrap();
        assert_eq!(entry.fresh_lifetime(), 100);
        assert!(matches!(
            cache.lookup_at(&req, NOW + 99),
            CacheAction::Hit(_)
        ));
        assert!(matches!(
            cache.lookup_at(&req, NOW + 101),
            CacheAction::Miss
        ));
    }

    #[test]
    fn no_cache_always_revalidates_and_must_revalidate_blocks_stale() {
        let url = "https://example.com/feed";
        let req = get(url);
        let mut cache = HttpCache::new(DEFAULT_BUDGET);

        let res = response(url, 200, "v1", &[("cache-control", "max-age=60, no-cache")]);
        cache.store_at(&req, &res, NOW);
        assert_eq!(cache.len(), 1, "still stored, just never reused blindly");
        assert!(matches!(cache.lookup_at(&req, NOW + 1), CacheAction::Miss));

        let mut cache = HttpCache::new(DEFAULT_BUDGET);
        let res = response(
            url,
            200,
            "v1",
            &[("cache-control", "max-age=10, must-revalidate")],
        );
        cache.store_at(&req, &res, NOW);
        // Fresh: served. Stale: refused, because the origin demanded it.
        assert!(cache.lookup_at(&req, NOW + 5).is_hit());
        assert!(matches!(cache.lookup_at(&req, NOW + 15), CacheAction::Miss));
    }

    #[test]
    fn vary_creates_separate_variants() {
        let url = "https://example.com/data.json";
        let gzip = response(
            url,
            200,
            "gzip-body",
            &[
                ("cache-control", "max-age=60"),
                ("vary", "Accept-Encoding, Cookie"),
            ],
        );
        let plain = response(
            url,
            200,
            "plain-body",
            &[
                ("cache-control", "max-age=60"),
                ("vary", "Accept-Encoding, Cookie"),
            ],
        );
        let gz = get(url)
            .with_header("accept-encoding", "gzip")
            .with_header("cookie", "a=1");
        let id = get(url)
            .with_header("accept-encoding", "identity")
            .with_header("cookie", "a=1");

        let mut cache = HttpCache::new(DEFAULT_BUDGET);
        cache.store_at(&gz, &gzip, NOW);
        cache.store_at(&id, &plain, NOW);
        assert_eq!(cache.len(), 2);
        assert_eq!(
            cache
                .lookup_at(&gz, NOW + 10)
                .entry()
                .unwrap()
                .body
                .as_slice(),
            b"gzip-body"
        );
        assert_eq!(
            cache
                .lookup_at(&id, NOW + 10)
                .entry()
                .unwrap()
                .body
                .as_slice(),
            b"plain-body"
        );

        // A combination that was never stored is a miss, and re-storing an
        // existing variant replaces it instead of piling up.
        let br = get(url)
            .with_header("accept-encoding", "br")
            .with_header("cookie", "a=1");
        assert!(matches!(cache.lookup_at(&br, NOW + 10), CacheAction::Miss));
        cache.store_at(&gz, &gzip, NOW + 5);
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn three_oh_four_refreshes_the_entry_and_keeps_the_body() {
        let url = "https://example.com/app.js";
        let req = get(url);
        let mut cache = HttpCache::new(DEFAULT_BUDGET);
        let res = response(
            url,
            200,
            "console.log(1)",
            &[
                ("cache-control", "max-age=10"),
                ("etag", "\"v1\""),
                ("last-modified", &format_http_date(NOW - 3600)),
            ],
        );
        let entry = cache.store_at(&req, &res, NOW).unwrap();
        assert_eq!(entry.etag.as_deref(), Some("\"v1\""));

        let mut cond = get(url);
        entry.conditional_headers(&mut cond.headers);
        assert_eq!(cond.headers.get("if-none-match"), Some("\"v1\""));
        assert!(cond.headers.contains("if-modified-since"));

        let not_modified = response(
            url,
            304,
            "",
            &[
                ("cache-control", "max-age=10"),
                ("etag", "\"v1\""),
                ("date", &format_http_date(NOW + 20)),
            ],
        );
        let refreshed = cache
            .update_validated_at(&req, &not_modified, NOW + 20)
            .unwrap();
        assert_eq!(refreshed.status, 200, "the 304 status must not leak out");
        assert_eq!(refreshed.body.as_slice(), b"console.log(1)");
        assert_eq!(refreshed.validated_at, Some(NOW + 20));
        assert!(cache.lookup_at(&req, NOW + 25).is_hit());

        // A `200` answer to the conditional means the body really changed.
        let changed = response(
            url,
            200,
            "console.log(2)",
            &[("cache-control", "max-age=10"), ("etag", "\"v2\"")],
        );
        let updated = cache.update_validated_at(&req, &changed, NOW + 30).unwrap();
        assert_eq!(updated.body.as_slice(), b"console.log(2)");
        assert_eq!(updated.etag.as_deref(), Some("\"v2\""));
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn writes_invalidate_and_the_budget_evicts_oldest_first() {
        let url = "https://example.com/list";
        let req = get(url);
        let mut cache = HttpCache::new(DEFAULT_BUDGET);
        cache.store_at(
            &req,
            &response(url, 200, "v1", &[("cache-control", "max-age=60")]),
            NOW,
        );
        assert!(cache.lookup_at(&req, NOW + 1).is_hit());

        // A POST to the same URL invalidates the stored copy (RFC 9111 §4.4).
        let post = Request::post(u(url), b"q=1".to_vec(), "application/x-www-form-urlencoded");
        assert!(cache
            .record_at(&post, &response(url, 200, "ok", &[]), NOW + 2)
            .is_none());
        assert!(matches!(cache.lookup_at(&req, NOW + 3), CacheAction::Miss));
        assert_eq!(cache.invalidate_url(&u(url)), 0, "already gone");

        let body = "x".repeat(100);
        let probe = response(url, 200, &body, &[("cache-control", "max-age=600")]);
        let per = CacheEntry::from_response(&get(url), &probe, NOW)
            .unwrap()
            .bytes;
        let mut small = HttpCache::new(per * 2 + 1);
        for i in 0..3u64 {
            let u = format!("https://example.com/{i}");
            let r = response(&u, 200, &body, &[("cache-control", "max-age=600")]);
            small.store_at(&get(&u), &r, NOW + i);
        }
        assert_eq!(small.len(), 2);
        assert_eq!(small.bytes(), per * 2);
        assert!(matches!(
            cache_lookup(&small, "https://example.com/0"),
            CacheAction::Miss
        ));
        assert!(cache_lookup(&small, "https://example.com/2").is_hit());
    }

    fn cache_lookup(cache: &HttpCache, url: &str) -> CacheAction {
        cache.lookup_at(&get(url), NOW + 1)
    }

    #[test]
    fn purge_and_host_invalidation() {
        let mut cache = HttpCache::new(DEFAULT_BUDGET);
        for url in [
            "https://a.example.com/1",
            "https://cdn.example.com/2",
            "https://other.test/3",
        ] {
            let r = response(url, 200, "body", &[("cache-control", "max-age=60")]);
            cache.store_at(&get(url), &r, NOW);
        }
        assert_eq!(cache.len(), 3);
        assert_eq!(cache.invalidate_host("example.com"), 2);
        assert_eq!(cache.len(), 1);
        assert_eq!(key_host(&cache.iter().next().unwrap().key), "other.test");
        assert_eq!(cache.purge_expired(NOW + 61), 1);
        assert!(cache.is_empty());
        assert_eq!(cache.bytes(), 0);
    }
}
