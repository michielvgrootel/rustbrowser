//! Frits networking: URL handling, HTTP fetching, caching, cookies.
//!
//! Everything the engine needs to turn a URL into bytes: an RFC-ish URL type
//! ([`url`]), the HTTP primitives ([`http`]), a cookie jar ([`cookies`]), an
//! in-memory HTTP cache ([`cache`]) and the client ([`client`]) that runs them
//! all against a real socket over a shared `tokio` runtime.

pub mod cache;
pub mod client;
pub mod cookies;
pub mod http;
pub mod storage;
pub mod url;

pub use cache::{CacheAction, CacheEntry, HttpCache, DEFAULT_BUDGET};
pub use client::{Client, Config as ClientConfig, NetError, Stats};
pub use cookies::{Cookie, Jar as CookieJar, SameSite};
pub use http::{
    decode_body, format_http_date, now_unix, parse_http_date, sniff_meta_charset, CacheControl,
    ContentType, Credentials, Destination, Headers, Method, Origin, Request, Response,
};
pub use storage::WebStorage;
pub use url::{Url, UrlError};
