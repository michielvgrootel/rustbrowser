//! The live network layer: turn a [`Request`] into a [`Response`].
//!
//! [`crate::http`], [`crate::cookies`] and [`crate::cache`] hold the rules; this
//! module is where they get applied to a real exchange. A [`Client`] owns a
//! cookie jar, an HTTP cache and a `reqwest` client, and [`Client::fetch`] runs
//! the pipeline a browser would:
//!
//! ```text
//!   cache lookup ──fresh──▶ return it            (Origin::MemoryCache)
//!        │
//!      miss / stale
//!        ▼
//!   build headers (Cookie, Sec-Fetch-*, Referer, conditional)
//!        ▼
//!   reqwest ──304──▶ fold into the entry          (Origin::Revalidated)
//!        │
//!        └──2xx/4xx/5xx──▶ store / invalidate, hand back (Origin::Network)
//!        │
//!      3xx ──▶ follow `Location`, recomputing cookies per hop
//! ```
//!
//! Only `http`/`https` reach a socket: `file:` is read from disk and `data:` is
//! decoded inline, so the rest of the engine can treat every scheme alike.
//!
//! The caller says what kind of request it is and the rest follows:
//! [`Request::get`] is an address-bar navigation, while a subresource sets its
//! `destination` and `initiator` so `Referer`, `Sec-Fetch-*` and `SameSite` can
//! be judged against the document that asked for it. Anything the caller sets on
//! `Request::headers` wins over what this module would have sent.
//!
//! The jar and cache live behind mutexes so a `Client` can be cloned and shared
//! across the engine's threads. The locks are never held across an `await`.
//!
//! Two known gaps, both waiting on the engine's task scheduler rather than on
//! this module: `stale-while-revalidate` is applied synchronously, so a request
//! waits for its conditional fetch instead of refreshing in the background, and
//! a background refresh has nowhere to be spawned from.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use thiserror::Error;

use crate::cache::{CacheAction, CacheEntry, HttpCache, DEFAULT_BUDGET};
use crate::cookies::{same_site, Jar};
use crate::http::{
    format_http_date, now_unix, Credentials, Destination, Headers, Method, Origin, Request,
    Response,
};
use crate::storage::WebStorage;
use crate::url::{Url, UrlError};

/// Counters for the devtools panel and for tests that assert the cache worked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Requests that reached the socket.
    pub network: u64,
    /// Responses served without touching the network.
    pub cache_hits: u64,
    /// Conditional requests that came back `304`.
    pub revalidations: u64,
    /// Stale entries served because the network failed (`stale-if-error`).
    pub stale_recovered: u64,
    /// Redirect hops followed.
    pub redirects: u64,
}

/// Everything that can go wrong between handing us a [`Request`] and handing
/// back a [`Response`].
#[derive(Debug, Error)]
pub enum NetError {
    #[error("network failure: {0}")]
    Http(#[from] reqwest::Error),
    #[error("bad url: {0}")]
    Url(#[from] UrlError),
    #[error("cannot fetch scheme `{0}`")]
    UnsupportedScheme(String),
    #[error("redirect chain longer than {0} hops")]
    TooManyRedirects(usize),
    #[error("redirect loop back to {0}")]
    RedirectLoop(String),
    #[error("`Location` header `{0}` is not a usable URL")]
    BadLocation(String),
    #[error("response body exceeds the {limit} byte limit")]
    TooLarge { limit: usize },
    #[error("local file error: {0}")]
    Io(#[from] std::io::Error),
}

/// Shorthand for the outcomes of this module; the error defaults to
/// [`NetError`] but a caller can name its own.
pub type Result<T, E = NetError> = std::result::Result<T, E>;

/// How to talk to the world. Cheap to clone; build one per profile.
#[derive(Clone, Debug)]
pub struct Config {
    /// Sent as `User-Agent`. Deliberately self-identifying for now.
    pub user_agent: String,
    /// Sent as `Accept-Language`.
    pub accept_language: String,
    /// Whole-exchange deadline, including body transfer.
    pub timeout: Duration,
    pub connect_timeout: Duration,
    /// `0` disables redirect following.
    pub max_redirects: usize,
    /// Bodies larger than this abort the exchange.
    pub max_response_bytes: usize,
    /// Turning this off is a devtools escape hatch, not a default.
    pub verify_tls: bool,
    /// Starting size of the in-memory HTTP cache, in bytes.
    pub cache_budget: usize,
    /// Appended to every request (telemetry opt-ins, testing overrides).
    pub extra_headers: Vec<(String, String)>,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            user_agent: "Frits/0.1 (+https://github.com/michielvgrootel/rustbrowser)".to_string(),
            accept_language: "en-US,en;q=0.9".to_string(),
            timeout: Duration::from_secs(30),
            connect_timeout: Duration::from_secs(10),
            max_redirects: 20,
            max_response_bytes: 64 << 20,
            verify_tls: true,
            cache_budget: DEFAULT_BUDGET,
            extra_headers: Vec::new(),
        }
    }
}

impl Config {
    pub fn new() -> Config {
        Config::default()
    }

    /// Build the `reqwest` client this config describes.
    fn build(&self) -> Result<reqwest::Client, NetError> {
        let mut b = reqwest::Client::builder()
            .user_agent(self.user_agent.clone())
            // We follow hops ourselves: `Cookie`, `Sec-Fetch-*` and `Referer`
            // all have to be recomputed once the origin changes.
            .redirect(reqwest::redirect::Policy::none())
            // The jar in this module is the only cookie store.
            .cookie_store(false)
            .timeout(self.timeout)
            .connect_timeout(self.connect_timeout)
            .tcp_nodelay(true)
            .gzip(true)
            .brotli(true)
            .deflate(true)
            .zstd(true);
        if !self.verify_tls {
            b = b
                .danger_accept_invalid_certs(true)
                .danger_accept_invalid_hostnames(true);
        }
        let mut defaults = HeaderMap::new();
        for (name, value) in &self.extra_headers {
            if let (Ok(k), Ok(v)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_bytes(value.as_bytes()),
            ) {
                defaults.insert(k, v);
            }
        }
        Ok(b.default_headers(defaults).build()?)
    }
}

/// What just happened, for the counters.
#[derive(Clone, Copy)]
enum Event {
    Network,
    CacheHit,
    Revalidated,
    StaleRecovered,
    Redirect,
}

#[derive(Default, Debug)]
struct Counters {
    network: AtomicU64,
    cache_hits: AtomicU64,
    revalidations: AtomicU64,
    stale_recovered: AtomicU64,
    redirects: AtomicU64,
}

impl Counters {
    fn bump(&self, e: Event) {
        let cell = match e {
            Event::Network => &self.network,
            Event::CacheHit => &self.cache_hits,
            Event::Revalidated => &self.revalidations,
            Event::StaleRecovered => &self.stale_recovered,
            Event::Redirect => &self.redirects,
        };
        cell.fetch_add(1, Ordering::Relaxed);
    }

    fn snapshot(&self) -> Stats {
        Stats {
            network: self.network.load(Ordering::Relaxed),
            cache_hits: self.cache_hits.load(Ordering::Relaxed),
            revalidations: self.revalidations.load(Ordering::Relaxed),
            stale_recovered: self.stale_recovered.load(Ordering::Relaxed),
            redirects: self.redirects.load(Ordering::Relaxed),
        }
    }
}

/// Poisoning only happens if a caller panicked while holding the lock, which is
/// no reason to take the whole fetch pipeline down with it.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A browser context's network stack and profile storage.
/// Cloning shares the jar, cache and `localStorage`, which is what a tab and its
/// subresources need.
#[derive(Clone)]
pub struct Client {
    config: Arc<Config>,
    http: Arc<reqwest::Client>,
    jar: Arc<Mutex<Jar>>,
    cache: Arc<Mutex<HttpCache>>,
    storage: Arc<Mutex<WebStorage>>,
    counters: Arc<Counters>,
}

impl Client {
    pub fn new(config: Config) -> Result<Client, NetError> {
        let budget = config.cache_budget;
        let http = config.build()?;
        Ok(Client {
            jar: Arc::new(Mutex::new(Jar::new())),
            cache: Arc::new(Mutex::new(HttpCache::new(budget))),
            storage: Arc::new(Mutex::new(WebStorage::default())),
            config: Arc::new(config),
            http: Arc::new(http),
            counters: Arc::new(Counters::default()),
        })
    }

    /// A client with the stock settings.
    pub fn default_client() -> Result<Client, NetError> {
        Client::new(Config::default())
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn stats(&self) -> Stats {
        self.counters.snapshot()
    }

    /// Direct access to the jar — `document.cookie` and profile saving need it.
    pub fn jar(&self) -> MutexGuard<'_, Jar> {
        lock(&self.jar)
    }

    pub fn cache(&self) -> MutexGuard<'_, HttpCache> {
        lock(&self.cache)
    }

    /// Origin-scoped `localStorage`, shared by every clone of this client.
    pub fn storage(&self) -> MutexGuard<'_, WebStorage> {
        lock(&self.storage)
    }

    /// The "clear browsing data" button.
    pub fn clear_browsing_data(&self) {
        lock(&self.jar).clear();
        lock(&self.cache).clear();
        lock(&self.storage).clear_all();
    }

    /// Credit every `Set-Cookie` on a live response to the jar. A cached copy
    /// carries none — storing strips them — so a hit never replays cookies.
    fn store_cookies(&self, res: &Response) {
        self.store_cookies_from(&res.url, &res.headers);
    }

    fn store_cookies_from(&self, url: &Url, headers: &Headers) {
        let mut raw = headers.get_all("set-cookie").peekable();
        if raw.peek().is_none() {
            return;
        }
        let now = now_unix();
        let mut jar = lock(&self.jar);
        for header in raw {
            jar.set_from_response(url, header, true, now);
        }
    }

    /// Load a URL string as a document navigation.
    pub async fn get(&self, url: &str) -> Result<Response, NetError> {
        self.fetch(Request::get(Url::parse(url)?)).await
    }

    /// Load a URL and decode it with the charset the response declared.
    pub async fn get_text(&self, url: &str) -> Result<String, NetError> {
        Ok(self.get(url).await?.body_text())
    }

    /// [`Client::fetch`] for callers that already hold a [`Request`].
    pub async fn send(&self, req: Request) -> Result<Response, NetError> {
        self.fetch(req).await
    }

    #[allow(clippy::result_large_err)]
    pub fn get_blocking(&self, url: &str) -> Result<Response, NetError> {
        block_on(self.get(url))
    }

    #[allow(clippy::result_large_err)]
    pub fn fetch_blocking(&self, req: Request) -> Result<Response, NetError> {
        block_on(self.fetch(req))
    }

    /// The whole pipeline: cache, cookies, conditional revalidation, redirects.
    pub async fn fetch(&self, req: Request) -> Result<Response, NetError> {
        let mut req = req;
        // Fragments are not sent on the wire, but they are part of the URL a
        // redirect produces. Keep them in the history so `#one` -> `#two` is a
        // real navigation rather than a false loop, while an exact repeat is
        // still caught immediately.
        let mut visited = vec![req.url.serialize()];
        loop {
            let mut res = self.fetch_one(&req).await?;
            // reqwest has already removed the fragment from the socket URL;
            // put the request's fragment back for the caller and cookie jar.
            res.url = req.url.clone();
            // Every hop gets to set cookies when its credential mode allows them,
            // including a redirect that never reaches the caller.
            if credentials_allow(&req, &res.url) {
                self.store_cookies(&res);
            }
            if !res.is_redirect() {
                return Ok(res);
            }
            let Some(loc) = res.location().map(|s| s.trim().to_string()) else {
                return Ok(res);
            };
            if self.config.max_redirects == 0 {
                return Ok(res);
            }
            if visited.len() > self.config.max_redirects {
                return Err(NetError::TooManyRedirects(self.config.max_redirects));
            }
            let mut next = Url::parse_relative(&loc, Some(&req.url))
                .map_err(|_| NetError::BadLocation(loc.clone()))?;
            if !is_http(&next) {
                return Err(NetError::BadLocation(next.serialize()));
            }
            // Fetch inherits the request fragment when Location has none of
            // its own; only an explicit `#…` replaces it.
            if next.fragment.is_none() {
                next.fragment = req.url.fragment.clone();
            }
            let key = next.serialize();
            if visited.contains(&key) {
                return Err(NetError::RedirectLoop(key));
            }
            visited.push(key);
            self.counters.bump(Event::Redirect);
            req = redirect_request(req, &next, res.status);
        }
    }

    /// One URL, cache first. Never follows redirects.
    async fn fetch_one(&self, req: &Request) -> Result<Response, NetError> {
        match req.url.scheme.as_str() {
            "file" => return file_response(&req.url, self.config.max_response_bytes),
            "data" => return data_response(&req.url, self.config.max_response_bytes),
            _ => {}
        }
        if !is_http(&req.url) {
            return Err(NetError::UnsupportedScheme(req.url.scheme.clone()));
        }

        let now = now_unix();
        // A reload sends `Cache-Control: no-cache`, a hard reload `no-store`.
        let req_cc = req.headers.cache_control();
        // The cache key does not include credentials. A response cached under one
        // mode must not be replayed to another, so non-include modes go to the wire.
        let bypass = req_cc.no_cache
            || req_cc.no_store
            || req_cc.max_age == Some(0)
            || req.credentials != Credentials::Include;
        let action = if bypass {
            CacheAction::Miss
        } else {
            lock(&self.cache).lookup_at(req, now)
        };
        // A stale copy we may serve if validation works out or the origin dies.
        let stale = match action {
            CacheAction::Hit(entry) => {
                self.counters.bump(Event::CacheHit);
                return Ok(response_from_entry(&entry, Origin::MemoryCache));
            }
            CacheAction::Stale { entry, .. } => Some(entry),
            CacheAction::Miss => None,
        };

        let mut outgoing = req.clone();
        if let Some(entry) = &stale {
            entry.conditional_headers(&mut outgoing.headers);
        }
        match self.exchange(&outgoing).await {
            Ok(res) => Ok(self.after_exchange(&outgoing, res, stale, req_cc.no_store)),
            Err(e) => match stale {
                // `stale-if-error`: the origin is unreachable, but it left
                // permission to serve this copy anyway.
                Some(entry) if serves_on_error(&entry, now_unix()) => {
                    self.counters.bump(Event::StaleRecovered);
                    Ok(response_from_entry(&entry, Origin::MemoryCache))
                }
                _ => Err(e),
            },
        }
    }

    /// Cache bookkeeping for a response that came off the wire, plus the
    /// response the caller should see (`304` becomes the stored body again).
    fn after_exchange(
        &self,
        req: &Request,
        res: Response,
        stale: Option<CacheEntry>,
        no_store: bool,
    ) -> Response {
        let mut cache = lock(&self.cache);
        if res.is_not_modified() {
            // A `304` may still refresh a cookie, and its header block never
            // reaches the caller, so credit it here instead when credentials allow it.
            if credentials_allow(req, &res.url) {
                self.store_cookies_from(&res.url, &res.headers);
            }
            let Some(old) = stale else {
                // A `304` for something we never stored is meaningless; hand it
                // back as-is and let the caller decide what it means.
                return res;
            };
            self.counters.bump(Event::Revalidated);
            let folded = cache
                .update_validated_at(req, &res, now_unix())
                .unwrap_or(old);
            return response_from_entry(&folded, Origin::Revalidated);
        }
        // `no-store` skips storing, but a write still purges what it broke.
        // Non-include modes also skip storing: their responses may differ by cookie.
        if !req.method.is_safe() {
            cache.record_at(req, &res, now_unix());
        } else if !no_store && req.credentials == Credentials::Include {
            cache.record_at(req, &res, now_unix());
        }
        res
    }

    /// One exchange over the socket: no cache, no redirects.
    async fn exchange(&self, req: &Request) -> Result<Response, NetError> {
        let started = Instant::now();
        let headers = self.request_headers(req, now_unix());
        let mut builder = self
            .http
            .request(http_method(req.method), req.url.without_fragment())
            .headers(to_reqwest(&headers));
        if !req.body.is_empty() {
            builder = builder.body(req.body.clone());
        }
        let mut res = builder.send().await?;
        self.counters.bump(Event::Network);

        let mut out = Headers::new();
        for (name, value) in res.headers().iter() {
            out.append(name.as_str(), &String::from_utf8_lossy(value.as_bytes()));
        }
        let limit = self.config.max_response_bytes;
        let mut body: Vec<u8> = Vec::new();
        while let Some(chunk) = res.chunk().await? {
            if body.len() + chunk.len() > limit {
                return Err(NetError::TooLarge { limit });
            }
            body.extend_from_slice(&chunk);
        }

        let url = Url::parse(res.url().as_str()).unwrap_or_else(|_| req.url.clone());
        let mut response = Response::new(url, res.status().as_u16(), body);
        response.headers = out;
        response.elapsed_ms = started.elapsed().as_millis() as u64;
        Ok(response)
    }

    /// The headers a browser would send. Anything the caller set by hand wins,
    /// which is what lets tests and `fetch()` pin a value.
    fn request_headers(&self, req: &Request, now: u64) -> Headers {
        let mut h = req.headers.clone();
        let initiator = req.initiator.as_ref();
        set_if_absent(&mut h, "user-agent", &self.config.user_agent);
        set_if_absent(&mut h, "accept", accept_for(req.destination));
        set_if_absent(&mut h, "accept-language", &self.config.accept_language);
        set_if_absent(&mut h, "sec-fetch-mode", req.destination.mode());
        set_if_absent(&mut h, "sec-fetch-dest", sec_fetch_dest(req.destination));
        set_if_absent(
            &mut h,
            "sec-fetch-site",
            sec_fetch_site(initiator, &req.url),
        );
        if let Some(refer) = referer(initiator, &req.url) {
            set_if_absent(&mut h, "referer", &refer);
        }
        // CORS-mode requests and form posts identify their origin.
        if req.destination.mode() == "cors" || !req.method.is_safe() {
            set_if_absent(&mut h, "origin", &req.url.origin());
        }
        if !credentials_allow(req, &req.url) {
            // A script cannot override the credential mode by supplying Cookie itself.
            h.remove("cookie");
        } else if !h.contains("cookie") {
            let top_level = match req.destination {
                Destination::Document => Some(req.url.clone()),
                _ => initiator.cloned(),
            };
            let is_top_get = matches!(req.destination, Destination::Document)
                && !req.is_xmlhttp
                && req.method == Method::Get;
            if let Some(value) =
                lock(&self.jar).header_value(&req.url, top_level.as_ref(), is_top_get, now)
            {
                h.insert("cookie", &value);
            }
        }
        h
    }
}

/// One runtime for the whole process, so a blocking call and an async one can
/// share the connection pool. `block_on` refuses to nest, so never call the
/// `_blocking` helpers from inside a future.
fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        // Blocking callers already provide one thread per exchange. These workers
        // drive the shared async connection pool, so use the available cores
        // without turning a large machine into an unbounded thread farm.
        let workers = std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 8))
            .unwrap_or(2);
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(workers)
            .build()
            .expect("tokio runtime")
    })
}

fn block_on<F: std::future::Future>(fut: F) -> F::Output {
    runtime().block_on(fut)
}

fn is_http(url: &Url) -> bool {
    url.scheme == "http" || url.scheme == "https"
}

/// Whether this request's credential mode permits cookies for `url`.
fn credentials_allow(req: &Request, url: &Url) -> bool {
    match req.credentials {
        Credentials::Include => true,
        Credentials::Omit => false,
        Credentials::SameOrigin => req
            .initiator
            .as_ref()
            .is_some_and(|from| from.is_same_origin(url)),
    }
}

/// Only set what the caller left out.
fn set_if_absent(h: &mut Headers, name: &str, value: &str) {
    if !h.contains(name) {
        h.insert(name, value);
    }
}

/// The `Accept` header, matching what each resource type asks for.
fn accept_for(d: Destination) -> &'static str {
    match d {
        Destination::Document => {
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8"
        }
        Destination::Stylesheet => "text/css,*/*;q=0.1",
        // Do not offer AVIF here: the decoder in `frits-engine` does not read it, and a
        // content-negotiating image host will otherwise return bytes we cannot paint.
        Destination::Image => "image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8",
        _ => "*/*",
    }
}

fn sec_fetch_dest(d: Destination) -> &'static str {
    match d {
        Destination::Document => "document",
        Destination::Stylesheet => "style",
        Destination::Script => "script",
        Destination::Image => "image",
        Destination::Font => "font",
        Destination::Media => "video",
        Destination::Xhr => "xhr",
        Destination::Fetch => "fetch",
        Destination::Other => "empty",
    }
}

fn sec_fetch_site(initiator: Option<&Url>, target: &Url) -> &'static str {
    let Some(from) = initiator else {
        return "none"; // typed into the address bar
    };
    if from.is_same_origin(target) {
        "same-origin"
    } else if from.scheme == target.scheme && same_site(from.host_str(), target.host_str()) {
        "same-site"
    } else {
        "cross-site"
    }
}

/// `strict-origin-when-cross-origin`, the default every browser ships with: a
/// same-origin navigation gets the full path, anything else gets the origin.
fn referer(from: Option<&Url>, target: &Url) -> Option<String> {
    let from = from?;
    if !is_http(from) {
        return None;
    }
    Some(if from.is_same_origin(target) {
        from.without_fragment()
    } else {
        // The `Origin:` header is a bare `scheme://host:port`; a `Referer` has
        // to be a URL, so the origin gets its root path back.
        let origin = from.origin();
        if origin.ends_with('/') {
            origin
        } else {
            format!("{origin}/")
        }
    })
}

fn http_method(m: Method) -> reqwest::Method {
    match m {
        Method::Get => reqwest::Method::GET,
        Method::Post => reqwest::Method::POST,
        Method::Head => reqwest::Method::HEAD,
        Method::Put => reqwest::Method::PUT,
        Method::Delete => reqwest::Method::DELETE,
        Method::Options => reqwest::Method::OPTIONS,
        Method::Patch => reqwest::Method::PATCH,
    }
}

/// Rebuild a caller-visible response from a stored entry. The `304` that
/// refreshed the entry never reaches the caller.
fn response_from_entry(entry: &CacheEntry, origin: Origin) -> Response {
    let mut res = Response::new(
        entry.url.clone(),
        entry.status,
        Arc::unwrap_or_clone(entry.body.clone()),
    );
    res.headers = entry.headers.clone();
    res.origin = origin;
    res
}

/// May a stale copy cover for a dead origin? Only `stale-if-error` says so;
/// `stale-while-revalidate` is permission to serve while refetching, not instead
/// of refetching successfully.
fn serves_on_error(entry: &CacheEntry, now: u64) -> bool {
    entry.stale_if_error_until().is_some_and(|end| now < end)
}

/// Prepare the next hop. Validators and credentials were minted for the URL we
/// just left, so they do not ride along.
fn redirect_request(mut req: Request, next: &Url, status: u16) -> Request {
    // 301/302/303 turn a POST into a GET; 307/308 repeat the request verbatim.
    if matches!(status, 301..=303) && req.method == Method::Post {
        req.method = Method::Get;
        req.body.clear();
        for name in ["content-type", "content-length", "transfer-encoding"] {
            req.headers.remove(name);
        }
    }
    if !req.url.is_same_origin(next) {
        for name in ["authorization", "proxy-authorization", "cookie"] {
            req.headers.remove(name);
        }
    }
    for name in ["if-none-match", "if-modified-since"] {
        req.headers.remove(name);
    }
    req.url = next.clone();
    req
}

/// `file:` never reaches a socket, but the engine still gets a real response so
/// local pages and remote ones go down the same path.
fn file_response(url: &Url, limit: usize) -> Result<Response, NetError> {
    let path = url
        .to_file_path()
        .ok_or_else(|| NetError::BadLocation(url.serialize()))?;
    let path = std::path::PathBuf::from(path);
    let meta = std::fs::metadata(&path)?;
    if meta.is_dir() {
        return Err(NetError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is a directory", path.display()),
        )));
    }
    if meta.len() as usize > limit {
        return Err(NetError::TooLarge { limit });
    }
    let body = std::fs::read(&path)?;
    let mut res = Response::new(url.clone(), 200, body);
    res.headers.insert("content-type", mime_for_path(&path));
    let len = res.body.len().to_string();
    res.headers.insert("content-length", &len);
    if let Ok(modified) = meta.modified() {
        let secs = modified
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        res.headers.insert("last-modified", &format_http_date(secs));
    }
    Ok(res)
}

/// Guess a local file's type the way a `file://` navigation would.
fn mime_for_path(path: &std::path::Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" | "xhtml" => "text/html",
        "css" => "text/css",
        "js" | "mjs" | "cjs" => "text/javascript",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/vnd.microsoft.icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "txt" | "md" => "text/plain",
        "xml" => "application/xml",
        "wasm" => "application/wasm",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

/// Names or values that cannot go on the wire are dropped, the way a browser
/// silently refuses a header a page is not allowed to set.
fn to_reqwest(headers: &Headers) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in headers.iter() {
        if let (Ok(k), Ok(v)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_bytes(value.as_bytes()),
        ) {
            map.append(k, v);
        }
    }
    map
}

/// `data:` URLs are decoded inline: no socket, no cache, no cookies.
fn data_response(url: &Url, limit: usize) -> Result<Response, NetError> {
    let raw = url.serialize();
    let spec = raw
        .strip_prefix("data:")
        .ok_or_else(|| NetError::BadLocation(raw.clone()))?;
    let (meta, payload) = spec
        .split_once(',')
        .ok_or_else(|| NetError::BadLocation(raw.clone()))?;
    let parts: Vec<&str> = meta
        .split(';')
        .filter(|p| !p.trim().eq_ignore_ascii_case("base64"))
        .collect();
    let base64 = parts.len() != meta.split(';').count();
    // RFC 2397: no media type at all means `text/plain`.
    let mime = match parts.first() {
        Some(p) if !p.trim().is_empty() => parts.join(";"),
        _ => "text/plain".to_string(),
    };
    let bytes = if base64 {
        decode_base64(payload)?
    } else {
        crate::url::decode(payload).into_bytes()
    };
    if bytes.len() > limit {
        return Err(NetError::TooLarge { limit });
    }
    let mut res = Response::new(url.clone(), 200, bytes);
    res.headers.insert("content-type", &mime);
    let len = res.body.len().to_string();
    res.headers.insert("content-length", &len);
    Ok(res)
}

/// Standard-alphabet base64, accepting the URL-safe alphabet and the chunk
/// separators RFC 2397 permits inside a `data:` URL.
fn decode_base64(input: &str) -> Result<Vec<u8>, NetError> {
    let mut out: Vec<u8> = Vec::with_capacity(input.len() / 4 * 3);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for ch in input.chars() {
        let val = match ch {
            'A'..='Z' => ch as u32 - 'A' as u32,
            'a'..='z' => ch as u32 - 'a' as u32 + 26,
            '0'..='9' => ch as u32 - '0' as u32 + 52,
            '+' | '-' => 62,
            '/' | '_' => 63,
            '=' | ';' => continue,
            c if c.is_whitespace() => continue,
            c => {
                return Err(NetError::BadLocation(format!(
                    "invalid base64 character `{c}`"
                )))
            }
        };
        acc = (acc << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener};
    use std::sync::Mutex as StdMutex;

    /// A scripted HTTP/1.1 server on the loopback interface: enough to drive
    /// cookies, caching and redirects without reaching the internet. The script
    /// gets the 1-based request index and the request head and returns the bytes
    /// to write; an empty answer stands in for a dead origin.
    struct TestServer {
        port: u16,
        requests: Arc<StdMutex<Vec<String>>>,
    }

    impl TestServer {
        fn start<F>(script: F) -> TestServer
        where
            F: Fn(usize, &str) -> Vec<u8> + Send + Sync + 'static,
        {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
            let port = listener.local_addr().expect("addr").port();
            let requests: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
            let seen = requests.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let Some(head) = read_request(&mut stream) else {
                        continue;
                    };
                    let n = {
                        let mut guard = lock(&seen);
                        guard.push(head.clone());
                        guard.len()
                    };
                    let bytes = script(n, &head);
                    if bytes.is_empty() {
                        let _ = stream.shutdown(Shutdown::Both);
                        continue;
                    }
                    let _ = stream.write_all(&bytes);
                    let _ = stream.flush();
                    let _ = stream.shutdown(Shutdown::Write);
                }
            });
            TestServer { port, requests }
        }

        fn url(&self, path: &str) -> String {
            format!("http://127.0.0.1:{}{path}", self.port)
        }

        fn hits(&self) -> usize {
            lock(&self.requests).len()
        }

        /// The head of request `n` (1-based), to assert what went on the wire.
        fn request(&self, n: usize) -> String {
            lock(&self.requests)
                .get(n.saturating_sub(1))
                .cloned()
                .unwrap_or_default()
        }
    }

    /// Read one request: the head, then whatever `Content-Length` promises, so
    /// the client is never reset mid-upload.
    fn read_request(stream: &mut std::net::TcpStream) -> Option<String> {
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 4096];
        let head_end = loop {
            let read = stream.read(&mut chunk).ok()?;
            if read == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..read]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
            if buf.len() > 1 << 16 {
                return None;
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
        let want = content_length(&head);
        let mut have = buf.len() - head_end;
        while have < want {
            let read = stream.read(&mut chunk).ok()?;
            if read == 0 {
                break;
            }
            have += read;
        }
        Some(head)
    }

    fn content_length(head: &str) -> usize {
        head.lines()
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
            .and_then(|(_, v)| v.trim().parse().ok())
            .unwrap_or(0)
    }

    /// Assemble a wire response. `Content-Length` and `Connection: close` are
    /// added, which is also what keeps it to one connection per request.
    fn response(status: &str, headers: &[&str], body: &[u8]) -> Vec<u8> {
        let mut out = format!("HTTP/1.1 {status}\r\n");
        for h in headers {
            out.push_str(h);
            out.push_str("\r\n");
        }
        if status.starts_with("304") || status.starts_with("204") {
            out.push_str("Connection: close\r\n\r\n");
        } else {
            out.push_str(&format!(
                "Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            ));
        }
        let mut bytes = out.into_bytes();
        bytes.extend_from_slice(body);
        bytes
    }

    fn test_client() -> Client {
        Client::new(Config {
            user_agent: "FritsTest/0.1".to_string(),
            timeout: Duration::from_secs(5),
            connect_timeout: Duration::from_secs(2),
            ..Default::default()
        })
        .expect("client")
    }

    #[test]
    fn cloned_clients_share_storage_and_clear_browsing_data_clears_it() {
        let client = test_client();
        let other = client.clone();
        client.storage().set(
            "https://example.test",
            "consent".to_string(),
            "yes".to_string(),
        );
        assert_eq!(
            other
                .storage()
                .entries("https://example.test")
                .get("consent"),
            Some(&"yes".to_string())
        );

        other.clear_browsing_data();
        assert!(client.storage().entries("https://example.test").is_empty());
    }

    #[test]
    fn a_set_cookie_is_stored_and_sent_back() {
        let server = TestServer::start(|n, head| {
            let mut headers = vec!["Content-Type: text/plain", "Cache-Control: no-store"];
            if n == 1 {
                headers.push("Set-Cookie: sid=42; Path=/");
            }
            // Header names arrive lowercased from `reqwest`; match like a server
            // would, case-insensitively.
            let sent = head.to_ascii_lowercase();
            let body = if sent.contains("cookie: sid=42") {
                "welcome back"
            } else {
                "anonymous"
            };
            response("200 OK", &headers, body.as_bytes())
        });
        let client = test_client();
        let url = server.url("/profile");

        let first = client.get_blocking(&url).expect("first");
        assert_eq!(first.body_text(), "anonymous");
        assert_eq!(client.jar().len(), 1);

        let second = client.get_blocking(&url).expect("second");
        assert_eq!(
            second.body_text(),
            "welcome back",
            "second request was:\n{}",
            server.request(2)
        );
        assert_eq!(server.hits(), 2, "no-store must not be cached");
    }

    #[test]
    fn fetch_credentials_control_cookie_sending_and_storage() {
        let server = TestServer::start(|_, head| {
            let body = if head.to_ascii_lowercase().contains("cookie: sid=42") {
                "credentialed"
            } else {
                "anonymous"
            };
            response(
                "200 OK",
                &[
                    "Content-Type: text/plain",
                    "Cache-Control: no-store",
                    "Set-Cookie: sid=99; Path=/",
                ],
                body.as_bytes(),
            )
        });
        let client = test_client();
        let url = Url::parse(&server.url("/profile")).expect("URL");
        client
            .jar()
            .set_from_response(&url, "sid=42; Path=/", true, now_unix());
        let mut request = Request::get(url.clone());
        request.destination = Destination::Fetch;
        request.initiator = Some(url.clone());
        request.credentials = Credentials::Omit;

        let omitted = client.fetch_blocking(request.clone()).expect("omit");
        assert_eq!(omitted.body_text(), "anonymous");
        assert!(!server.request(1).to_ascii_lowercase().contains("cookie:"));
        assert_eq!(
            client.jar().get(&url, "sid", now_unix()).unwrap().value,
            "42"
        );

        request.credentials = Credentials::Include;
        let included = client.fetch_blocking(request).expect("include");
        assert_eq!(included.body_text(), "credentialed");
        assert!(server
            .request(2)
            .to_ascii_lowercase()
            .contains("cookie: sid=42"));
        assert_eq!(
            client.jar().get(&url, "sid", now_unix()).unwrap().value,
            "99"
        );
    }

    #[test]
    fn non_include_fetch_responses_do_not_share_the_credentialed_cache() {
        let server = TestServer::start(|n, _| {
            response(
                "200 OK",
                &["Content-Type: text/plain", "Cache-Control: max-age=600"],
                format!("visit {n}").as_bytes(),
            )
        });
        let client = test_client();
        let url = Url::parse(&server.url("/profile")).expect("URL");
        let mut included = Request::get(url);
        included.destination = Destination::Fetch;
        assert_eq!(
            client.fetch_blocking(included.clone()).unwrap().body_text(),
            "visit 1"
        );

        let mut omitted = included.clone();
        omitted.credentials = Credentials::Omit;
        assert_eq!(
            client.fetch_blocking(omitted).unwrap().body_text(),
            "visit 2"
        );
        assert_eq!(server.hits(), 2, "omit must not read the include entry");
        assert_eq!(
            client.fetch_blocking(included).unwrap().body_text(),
            "visit 1",
            "omit must not overwrite the include entry"
        );
        assert_eq!(server.hits(), 2, "the include entry remains reusable");
    }

    #[test]
    fn navigation_headers_go_on_the_wire() {
        let server =
            TestServer::start(|_, _| response("200 OK", &["Content-Type: text/plain"], b"ok"));
        let client = test_client();
        client.get_blocking(&server.url("/home")).expect("fetch");

        let head = server.request(1);
        assert!(head.starts_with("GET /home HTTP/1.1"), "{head}");
        let lower = head.to_ascii_lowercase();
        assert!(lower.contains("user-agent: fritstest/0.1"), "{head}");
        assert!(lower.contains("sec-fetch-mode: navigate"), "{head}");
        assert!(lower.contains("sec-fetch-dest: document"), "{head}");
        assert!(lower.contains("sec-fetch-site: none"), "{head}");
        assert!(lower.contains("text/html"), "{head}");
        assert!(!lower.contains("cookie:"), "nothing to send yet");
    }

    #[test]
    fn a_fresh_entry_is_served_without_the_network() {
        let server = TestServer::start(|n, _| {
            response(
                "200 OK",
                &["Content-Type: text/plain", "Cache-Control: max-age=600"],
                format!("visit {n}").as_bytes(),
            )
        });
        let client = test_client();
        let url = server.url("/style.css");

        let first = client.get_blocking(&url).expect("first");
        assert_eq!(first.body_text(), "visit 1");
        assert_eq!(first.origin, Origin::Network);

        let second = client.get_blocking(&url).expect("second");
        assert_eq!(second.body_text(), "visit 1");
        assert_eq!(second.origin, Origin::MemoryCache);
        assert_eq!(server.hits(), 1);
        assert_eq!(client.stats().cache_hits, 1);
        assert_eq!(client.cache().len(), 1);
    }

    #[test]
    fn a_no_cache_entry_comes_back_as_a_304() {
        let server = TestServer::start(|n, head| {
            if n == 1 {
                response(
                    "200 OK",
                    &[
                        "Content-Type: text/plain",
                        "Cache-Control: no-cache",
                        "ETag: \"v1\"",
                    ],
                    b"first body",
                )
            } else {
                let sent = head.to_ascii_lowercase();
                assert!(sent.contains("if-none-match: \"v1\""), "{head}");
                response(
                    "304 Not Modified",
                    &["ETag: \"v1\"", "Cache-Control: no-cache"],
                    b"",
                )
            }
        });
        let client = test_client();
        let url = server.url("/article.html");

        let first = client.get_blocking(&url).expect("first");
        assert_eq!(first.body_text(), "first body");

        let second = client.get_blocking(&url).expect("second");
        assert_eq!(
            second.body_text(),
            "first body",
            "the 304 must be folded away"
        );
        assert_eq!(second.status, 200);
        assert_eq!(second.origin, Origin::Revalidated);
        assert_eq!(server.hits(), 2, "revalidation still costs a round trip");
        assert_eq!(client.stats().revalidations, 1);
    }

    #[test]
    fn a_dead_origin_falls_back_to_the_stale_copy() {
        let server = TestServer::start(|n, _| {
            if n == 1 {
                response(
                    "200 OK",
                    &[
                        "Content-Type: text/plain",
                        "Cache-Control: max-age=0, stale-if-error=600",
                        "ETag: \"x\"",
                    ],
                    b"saved copy",
                )
            } else {
                Vec::new() // hang up: the origin is down
            }
        });
        let client = test_client();
        let url = server.url("/home");

        let first = client.get_blocking(&url).expect("first");
        assert_eq!(first.body_text(), "saved copy");
        let recovered = client.get_blocking(&url).expect("stale recovery");
        assert_eq!(recovered.body_text(), "saved copy");
        assert_eq!(recovered.origin, Origin::MemoryCache);
        assert_eq!(client.stats().stale_recovered, 1);
    }

    #[test]
    fn a_redirect_keeps_its_cookies_and_counts_itself() {
        let server = TestServer::start(|n, _| {
            if n == 1 {
                response(
                    "302 Found",
                    &[
                        "Location: /final",
                        "Set-Cookie: hop=1; Path=/",
                        "Cache-Control: no-store",
                    ],
                    b"",
                )
            } else {
                response(
                    "200 OK",
                    &["Content-Type: text/plain", "Cache-Control: no-store"],
                    b"arrived",
                )
            }
        });
        let client = test_client();

        let res = client
            .get_blocking(&server.url("/start"))
            .expect("redirect");
        assert_eq!(res.url.path, "/final", "the caller sees the final URL");
        assert_eq!(res.body_text(), "arrived");
        assert_eq!(server.hits(), 2);
        assert_eq!(client.stats().redirects, 1);
        // A same-origin hop keeps the cookie the first hop handed out.
        let hop = server.request(2).to_ascii_lowercase();
        assert!(
            hop.contains("cookie: hop=1"),
            "cookie lost on redirect:\n{hop}"
        );
    }

    #[test]
    fn a_see_other_puts_the_post_down() {
        let server = TestServer::start(|n, _| match n {
            1 => response(
                "303 See Other",
                &["Location: /done", "Cache-Control: no-store"],
                b"",
            ),
            _ => response(
                "200 OK",
                &["Content-Type: text/plain", "Cache-Control: no-store"],
                b"thanks",
            ),
        });
        let client = test_client();
        let url = server.url("/submit");

        let req = Request::post(
            Url::parse(&url).expect("url"),
            b"name=frits".to_vec(),
            "application/x-www-form-urlencoded",
        );
        let res = client.fetch_blocking(req).expect("post + 303");
        assert_eq!(res.body_text(), "thanks");
        // The follow-up is a plain GET: no body, no `Content-Type`.
        let second = server.request(2);
        assert!(second.starts_with("GET /done HTTP/1.1"), "{second}");
        let lower = second.to_ascii_lowercase();
        assert!(!lower.contains("content-type"), "{second}");
        assert!(!lower.contains("content-length"), "{second}");
    }

    #[test]
    fn redirect_runs_are_caught() {
        // Straight back to the URL we just left.
        let looped = TestServer::start(|_, _| {
            response(
                "302 Found",
                &["Location: /start", "Cache-Control: no-store"],
                b"",
            )
        });
        let client = test_client();
        let err = client
            .get_blocking(&looped.url("/start"))
            .expect_err("should be a loop");
        assert!(matches!(err, NetError::RedirectLoop(_)), "{err}");

        // Always onward to a fresh path, but never arriving.
        let endless = TestServer::start(|n, _| {
            response(
                "302 Found",
                &[&format!("Location: /r{n}"), "Cache-Control: no-store"],
                b"",
            )
        });
        let capped = Client::new(Config {
            max_redirects: 2,
            ..Config::default()
        })
        .expect("client");
        let err = capped
            .get_blocking(&endless.url("/start"))
            .expect_err("should hit the cap");
        assert!(matches!(err, NetError::TooManyRedirects(2)), "{err}");
        assert_eq!(
            endless.hits(),
            3,
            "two hops are allowed, the third is refused"
        );
    }

    #[test]
    fn a_location_on_a_non_redirect_is_not_followed() {
        let server = TestServer::start(|n, _| {
            if n == 1 {
                response(
                    "200 OK",
                    &[
                        "Content-Type: text/plain",
                        "Location: /elsewhere",
                        "Cache-Control: no-store",
                    ],
                    b"the actual response",
                )
            } else {
                response("200 OK", &["Content-Type: text/plain"], b"wrong page")
            }
        });
        let client = test_client();
        let res = client
            .get_blocking(&server.url("/start"))
            .expect("a 200 response is returned");
        assert_eq!(res.status, 200);
        assert_eq!(res.body_text(), "the actual response");
        assert_eq!(server.hits(), 1, "Location alone does not redirect");
    }

    #[test]
    fn fragment_only_redirects_are_followed_without_losing_the_fragment() {
        let server = TestServer::start(|n, _| match n {
            1 => response(
                "302 Found",
                &["Location: /next", "Cache-Control: no-store"],
                b"",
            ),
            2 => response(
                "302 Found",
                &["Location: #section", "Cache-Control: no-store"],
                b"",
            ),
            _ => response(
                "200 OK",
                &["Content-Type: text/plain", "Cache-Control: no-store"],
                b"arrived",
            ),
        });
        let client = test_client();
        let res = client
            .get_blocking(&server.url("/start#old"))
            .expect("fragment redirects are not a loop");
        assert_eq!(res.url.serialize(), server.url("/next#section"));
        assert_eq!(res.body_text(), "arrived");
        assert_eq!(server.hits(), 3);
    }

    #[test]
    fn a_same_url_redirect_with_an_inherited_fragment_is_caught() {
        let server = TestServer::start(|_, _| {
            response(
                "302 Found",
                &["Location: /start", "Cache-Control: no-store"],
                b"",
            )
        });
        let client = test_client();
        let err = client
            .get_blocking(&server.url("/start#old"))
            .expect_err("the inherited fragment makes this an exact loop");
        assert!(matches!(err, NetError::RedirectLoop(_)), "{err}");
        assert_eq!(server.hits(), 1);
    }

    #[test]
    fn an_initiating_document_lets_the_server_know() {
        let server = TestServer::start(|_, _| {
            response(
                "200 OK",
                &["Content-Type: image/png", "Cache-Control: no-store"],
                b"png",
            )
        });
        let client = test_client();
        let mut req = Request::get(Url::parse(&server.url("/a/b.png")).expect("url"));
        req.initiator = Some(Url::parse("https://example.com/page?secret=1#top").expect("base"));
        req.destination = Destination::Image;
        client.fetch_blocking(req).expect("subresource");

        let lower = server.request(1).to_ascii_lowercase();
        assert!(lower.contains("sec-fetch-site: cross-site"), "{lower}");
        assert!(lower.contains("sec-fetch-dest: image"), "{lower}");
        assert!(lower.contains("accept: image/webp"), "{lower}");
        assert!(
            !lower.contains("image/avif"),
            "the image decoder cannot read AVIF: {lower}"
        );
        // Cross-origin, so only the origin leaks, not the query.
        assert!(lower.contains("referer: https://example.com/"), "{lower}");
        assert!(!lower.contains("secret"), "query leaked: {lower}");
    }

    #[test]
    fn inline_and_local_documents_skip_the_socket() {
        let client = test_client();
        let inline = client
            .get_blocking("data:text/plain,hello%20world")
            .expect("data url");
        assert_eq!(inline.body_text(), "hello world");
        assert_eq!(inline.header("content-type"), Some("text/plain"));

        let encoded = client
            .get_blocking("data:image/png;base64,aGVsbG8=")
            .expect("base64 data url");
        assert_eq!(encoded.body_text(), "hello");
        assert_eq!(encoded.header("content-type"), Some("image/png"));

        let path = std::env::temp_dir().join("frits-net-client-test.html");
        std::fs::write(&path, b"<p>local</p>").expect("write temp");
        let file = Url::from_file_path(path.to_str().expect("utf8 path"));
        let local = client.get_blocking(&file.serialize()).expect("file url");
        assert_eq!(local.body_text(), "<p>local</p>");
        assert_eq!(local.header("content-type"), Some("text/html"));
        assert_eq!(local.status, 200);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn oversize_and_unknown_schemes_are_refused() {
        let server = TestServer::start(|_, _| {
            response("200 OK", &["Content-Type: text/plain"], &vec![b'x'; 4096])
        });
        let small = Client::new(Config {
            max_response_bytes: 64,
            ..Config::default()
        })
        .expect("client");
        let err = small
            .get_blocking(&server.url("/big"))
            .expect_err("body should be refused");
        assert!(matches!(err, NetError::TooLarge { limit: 64 }), "{err}");

        let client = test_client();
        let err = client
            .get_blocking("gopher://example.com/70")
            .expect_err("scheme should be refused");
        match &err {
            NetError::UnsupportedScheme(scheme) => assert_eq!(scheme, "gopher"),
            other => panic!("wrong error: {other}"),
        }
    }

    #[test]
    fn an_error_status_is_still_a_response() {
        let server = TestServer::start(|_, _| {
            response("404 Not Found", &["Content-Type: text/plain"], b"gone")
        });
        let client = test_client();
        let res = client
            .get_blocking(&server.url("/missing"))
            .expect("404 is not a failure");
        assert_eq!(res.status, 404);
        assert!(!res.is_ok());
        assert_eq!(res.body_text(), "gone");
    }
}
