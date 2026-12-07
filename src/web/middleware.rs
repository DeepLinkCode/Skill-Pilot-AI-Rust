//! Middleware: trusted-proxy resolution, security headers, CSRF origin checks, production origin
//! enforcement, rate limiting and request logging.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use ipnet::IpNet;

use super::respond::{is_api, is_htmx, toast_header};
use super::{AppState, CurrentUser};
use crate::auth::AVATAR_HOSTS;

/// The client's real scheme, origin and IP, resolved once per request.
#[derive(Clone, Debug)]
pub struct ClientInfo {
    pub origin: String,
    pub ip: String,
}

fn first(h: &HeaderMap, name: &str) -> Option<String> {
    h.get(name)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').next().unwrap_or("").trim().to_lowercase())
        .filter(|s| !s.is_empty())
}

fn valid_host(h: &str) -> bool {
    h.len() <= 255 && !h.contains(['/', '\\', '@', ' ', '\t', '\r', '\n'])
}

fn trusted(nets: &[IpNet], ip: IpAddr) -> bool {
    let ip = match ip {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(v6)),
        v4 => v4,
    };
    nets.iter().any(|n| n.contains(&ip))
}

/// Forwarded headers are honoured only from TRUSTED_PROXIES; from anyone else they are ignored.
pub fn resolve_client(nets: &[IpNet], peer: Option<IpAddr>, headers: &HeaderMap) -> ClientInfo {
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("localhost")
        .to_lowercase();
    let peer_ip = peer.unwrap_or(IpAddr::from([127, 0, 0, 1]));
    let (mut scheme, mut host, mut ip) = ("http".to_string(), host, peer_ip.to_string());
    if trusted(nets, peer_ip) {
        if let Some(p) = first(headers, "x-forwarded-proto").filter(|p| p == "https" || p == "http")
        {
            scheme = p;
        }
        if let Some(h) = first(headers, "x-forwarded-host").filter(|h| valid_host(h)) {
            host = h;
        }
        // Walk X-Forwarded-For from the right; the first hop that is not a trusted proxy wins.
        let hops: Vec<String> = headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(',').map(|s| s.trim().to_string()))
            .collect();
        for h in hops.iter().rev() {
            match h.parse::<IpAddr>() {
                Ok(a) if !trusted(nets, a) => {
                    ip = a.to_string();
                    break;
                }
                Ok(_) => continue,
                Err(_) => break,
            }
        }
    }
    ClientInfo {
        origin: format!("{scheme}://{host}"),
        ip,
    }
}

pub async fn client_info(State(st): State<AppState>, mut req: Request, next: Next) -> Response {
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip());
    let info = resolve_client(&st.app.config.trusted_proxies, peer, req.headers());
    req.extensions_mut().insert(info);
    next.run(req).await
}

pub async fn security_headers(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    let csp = format!(
        "default-src 'self'; style-src 'self'; script-src 'self'; img-src 'self' data: {}; connect-src 'self'; form-action 'self' https:; base-uri 'none'; object-src 'none'; frame-ancestors 'none'",
        AVATAR_HOSTS.join(" ")
    );
    for (k, v) in [
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
        ("cross-origin-opener-policy", "same-origin"),
        (
            "permissions-policy",
            "camera=(), microphone=(), geolocation=(), payment=()",
        ),
    ] {
        h.insert(k, HeaderValue::from_static(v));
    }
    h.entry("referrer-policy")
        .or_insert(HeaderValue::from_static("same-origin"));
    if let Ok(v) = HeaderValue::from_str(&csp) {
        h.insert("content-security-policy", v);
    }
    res
}

/// Rejects cross-site state-changing requests (CSRF): Sec-Fetch-Site or Origin must match an
/// allowed origin. Same semantics as Go's CrossOriginProtection.
pub async fn cross_origin(State(st): State<AppState>, req: Request, next: Next) -> Response {
    if matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
        return next.run(req).await;
    }
    let h = req.headers();
    let origin = h.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    let site = h.get("sec-fetch-site").and_then(|v| v.to_str().ok());
    let allowed = match (origin, site) {
        (Some(o), _) if st.app.config.origin_allowed(o) => true,
        (_, Some("same-origin" | "none")) => true,
        (Some(o), _) => req
            .extensions()
            .get::<ClientInfo>()
            .is_some_and(|c| c.origin.eq_ignore_ascii_case(o)),
        (None, Some(_)) => false,
        // Neither header: not a browser request (curl, tests); SameSite cookies still apply.
        (None, None) => true,
    };
    if allowed {
        next.run(req).await
    } else {
        (StatusCode::FORBIDDEN, "cross-origin request rejected").into_response()
    }
}

/// Production only: requests that did not arrive on an allowed origin are redirected to the
/// canonical HTTPS URL; HTTPS responses carry HSTS. /healthz stays reachable for probes.
pub async fn enforce_origin(State(st): State<AppState>, req: Request, next: Next) -> Response {
    let cfg = &st.app.config;
    if !cfg.production() {
        return next.run(req).await;
    }
    let origin = req
        .extensions()
        .get::<ClientInfo>()
        .map(|c| c.origin.clone())
        .unwrap_or_default();
    if req.uri().path() != "/healthz" && !cfg.origin_allowed(&origin) {
        if matches!(*req.method(), Method::GET | Method::HEAD) {
            let target = format!(
                "{}{}",
                cfg.base_url,
                req.uri()
                    .path_and_query()
                    .map(|p| p.as_str())
                    .unwrap_or("/")
            );
            return Redirect::permanent(&target).into_response();
        }
        return (
            StatusCode::MISDIRECTED_REQUEST,
            format!("Use {}", cfg.base_url),
        )
            .into_response();
    }
    let mut res = next.run(req).await;
    if origin.starts_with("https://") {
        res.headers_mut().insert(
            "strict-transport-security",
            HeaderValue::from_static("max-age=31536000"),
        );
    }
    res
}

pub async fn no_store(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

pub async fn no_index(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    res.headers_mut().insert(
        "x-robots-tag",
        HeaderValue::from_static("noindex, nofollow"),
    );
    res.headers_mut()
        .insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    res
}

/// Versioned asset URLs (?v=hash) are cached for a year, anything else briefly.
pub async fn cache_static(req: Request, next: Next) -> Response {
    let versioned = req.uri().query().is_some_and(|q| q.contains("v="));
    let mut res = next.run(req).await;
    let v = if versioned {
        "public, max-age=31536000, immutable"
    } else {
        "public, max-age=300"
    };
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(v));
    res
}

pub async fn log_requests(req: Request, next: Next) -> Response {
    let (method, path) = (req.method().clone(), req.uri().path().to_string());
    let ip = req
        .extensions()
        .get::<ClientInfo>()
        .map(|c| c.ip.clone())
        .unwrap_or_default();
    let start = Instant::now();
    let res = next.run(req).await;
    if path != "/healthz" && !path.starts_with("/static/") {
        tracing::info!(%method, %path, status = res.status().as_u16(), dur_ms = start.elapsed().as_millis() as u64, %ip, "http");
    }
    res
}

/// In-memory token bucket per client key (per instance).
pub struct RateLimiter {
    rate: f64,
    burst: f64,
    buckets: Mutex<HashMap<String, (f64, Instant)>>,
}

impl RateLimiter {
    pub fn new(per_minute: u32) -> Self {
        Self {
            rate: f64::from(per_minute) / 60.0,
            burst: f64::from((per_minute / 2).max(1)),
            buckets: Mutex::new(HashMap::new()),
        }
    }

    /// Takes a token; when empty, returns the wait before the next one.
    pub fn allow(&self, key: &str) -> Result<(), Duration> {
        let mut b = self.buckets.lock().expect("limiter lock");
        let now = Instant::now();
        if b.len() > 10_000 {
            b.retain(|_, (_, last)| now.duration_since(*last) < Duration::from_secs(600));
        }
        let (tokens, last) = b.entry(key.to_string()).or_insert((self.burst, now));
        *tokens = (*tokens + now.duration_since(*last).as_secs_f64() * self.rate).min(self.burst);
        *last = now;
        if *tokens >= 1.0 {
            *tokens -= 1.0;
            Ok(())
        } else {
            Err(Duration::from_secs_f64((1.0 - *tokens) / self.rate))
        }
    }
}

fn limited(req: &Request, wait: Duration) -> Response {
    let msg = "Too many requests. Please wait a moment and try again.";
    let secs = wait.as_secs_f64().ceil().max(1.0) as u64;
    let mut res = if is_api(req.uri().path()) {
        (
            StatusCode::TOO_MANY_REQUESTS,
            axum::Json(serde_json::json!({ "error": msg })),
        )
            .into_response()
    } else if is_htmx(req.headers()) {
        let mut r = StatusCode::TOO_MANY_REQUESTS.into_response();
        if let Ok(v) = HeaderValue::from_str(&toast_header(msg, "error")) {
            r.headers_mut().insert("hx-trigger", v);
        }
        r.headers_mut()
            .insert("hx-reswap", HeaderValue::from_static("none"));
        r
    } else {
        (StatusCode::TOO_MANY_REQUESTS, msg).into_response()
    };
    res.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(secs));
    res
}

fn limit_key(req: &Request) -> String {
    match req.extensions().get::<CurrentUser>() {
        Some(u) => format!("u:{}", u.id),
        None => format!(
            "ip:{}",
            req.extensions()
                .get::<ClientInfo>()
                .map(|c| c.ip.as_str())
                .unwrap_or("?")
        ),
    }
}

pub async fn login_limit(State(st): State<AppState>, req: Request, next: Next) -> Response {
    match st.login_limit.allow(&limit_key(&req)) {
        Ok(()) => next.run(req).await,
        Err(w) => limited(&req, w),
    }
}

pub async fn llm_limit(State(st): State<AppState>, req: Request, next: Next) -> Response {
    match st.llm_limit.allow(&limit_key(&req)) {
        Ok(()) => next.run(req).await,
        Err(w) => limited(&req, w),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.append(
                axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        h
    }

    #[test]
    fn forwarded_headers_only_from_trusted_proxies() {
        let nets: Vec<IpNet> = vec!["172.18.0.1/32".parse().unwrap()];
        let h = headers(&[
            ("host", "app:8080"),
            ("x-forwarded-proto", "https"),
            ("x-forwarded-host", "skill.example"),
            ("x-forwarded-for", "203.0.113.9, 172.18.0.1"),
        ]);
        let c = resolve_client(&nets, Some("172.18.0.1".parse().unwrap()), &h);
        assert_eq!(
            (c.origin.as_str(), c.ip.as_str()),
            ("https://skill.example", "203.0.113.9")
        );
        let spoof = resolve_client(&nets, Some("198.51.100.7".parse().unwrap()), &h);
        assert_eq!(
            (spoof.origin.as_str(), spoof.ip.as_str()),
            ("http://app:8080", "198.51.100.7")
        );
        let bad_host = headers(&[("host", "a"), ("x-forwarded-host", "evil.com/path")]);
        assert_eq!(
            resolve_client(&nets, Some("172.18.0.1".parse().unwrap()), &bad_host).origin,
            "http://a"
        );
    }

    #[test]
    fn rate_limiter_bursts_then_blocks() {
        let l = RateLimiter::new(4);
        assert!(l.allow("k").is_ok());
        assert!(l.allow("k").is_ok());
        assert!(l.allow("k").is_err());
        assert!(l.allow("other").is_ok());
    }
}
