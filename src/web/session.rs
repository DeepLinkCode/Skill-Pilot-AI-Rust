//! Server-side sessions: an opaque random token in an HttpOnly cookie, its keyed hash in Postgres.

use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::respond::{is_api, redirect};
use super::{AppState, CurrentUser};
use crate::apperr::AppError;
use crate::config::SessionConfig;

/// The random server-side session token (never a user ID).
pub const SESSION_COOKIE: &str = "sp_sid";
/// Binds a pending OIDC login to the browser that started it.
pub const LOGIN_COOKIE: &str = "sp_login";
/// The theme for signed-out pages.
pub const THEME_COOKIE: &str = "sp_theme";

/// Raw session token presented by the browser (set by `load` when valid).
#[derive(Clone)]
pub struct SessionToken(pub String);

/// The browser presented a session that is no longer valid.
#[derive(Clone, Copy)]
pub struct SessionExpired;

pub fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|kv| {
            let (k, v) = kv.trim().split_once('=')?;
            (k == name && !v.is_empty()).then(|| v.to_string())
        })
}

pub fn set_cookie(
    cfg: &SessionConfig,
    name: &str,
    value: &str,
    max_age: i64,
    lax: bool,
) -> HeaderValue {
    let same_site = if cfg.same_site_strict && !lax {
        "Strict"
    } else {
        "Lax"
    };
    let mut s =
        format!("{name}={value}; Path=/; HttpOnly; SameSite={same_site}; Max-Age={max_age}");
    if cfg.secure {
        s.push_str("; Secure");
    }
    HeaderValue::from_str(&s).expect("cookie is ASCII")
}

pub fn clear_cookie(cfg: &SessionConfig, name: &str) -> HeaderValue {
    set_cookie(cfg, name, "", 0, true)
}

/// Attaches the verified user (if any). Unknown or expired tokens are removed from the browser.
pub async fn load(State(st): State<AppState>, mut req: Request, next: Next) -> Response {
    let mut clear = false;
    if let Some(tok) = cookie(req.headers(), SESSION_COOKIE) {
        match st.app.auth.session(&tok, st.app.config.session.idle).await {
            Ok(Some(s)) => {
                req.extensions_mut().insert(CurrentUser { id: s.user_id });
                req.extensions_mut().insert(SessionToken(tok));
            }
            Ok(None) => {
                req.extensions_mut().insert(SessionExpired);
                clear = true;
            }
            Err(e) => {
                tracing::error!(err = %e, "session lookup failed");
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Service temporarily unavailable.",
                )
                    .into_response();
            }
        }
    }
    let mut res = next.run(req).await;
    if clear {
        res.headers_mut().append(
            header::SET_COOKIE,
            clear_cookie(&st.app.config.session, SESSION_COOKIE),
        );
    }
    res
}

/// Only requests with a valid session pass. The API answers 401; pages redirect to /login?next=…
pub async fn require_user(State(st): State<AppState>, req: Request, next: Next) -> Response {
    let mut expired = req.extensions().get::<SessionExpired>().is_some();
    if let Some(u) = req.extensions().get::<CurrentUser>().copied() {
        match st.app.profiles.get(u.id).await {
            Ok(_) => return next.run(req).await,
            Err(AppError::NotFound) => expired = true,
            Err(e) => {
                tracing::error!(err = %e, "profile lookup failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Something went wrong on our side. Please try again.",
                )
                    .into_response();
            }
        }
    }
    if is_api(req.uri().path()) {
        let mut r = (
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({ "error": "authentication required" })),
        )
            .into_response();
        r.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Session realm=\"SkillPilot AI\""),
        );
        return r;
    }
    let mut q = url::form_urlencoded::Serializer::new(String::new());
    if req.method() == axum::http::Method::GET && req.uri().path() != "/" {
        q.append_pair(
            "next",
            req.uri()
                .path_and_query()
                .map(|p| p.as_str())
                .unwrap_or("/"),
        );
    }
    if expired {
        q.append_pair("m", "expired");
    }
    let q = q.finish();
    let target = if q.is_empty() {
        "/login".to_string()
    } else {
        format!("/login?{q}")
    };
    let mut r = redirect(req.headers(), &target);
    if expired {
        r.headers_mut().append(
            header::SET_COOKIE,
            clear_cookie(&st.app.config.session, SESSION_COOKIE),
        );
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_parsing_and_flags() {
        let mut h = HeaderMap::new();
        h.insert(
            header::COOKIE,
            HeaderValue::from_static("a=1; sp_sid=tok; sp_theme=dark"),
        );
        assert_eq!(cookie(&h, "sp_sid").as_deref(), Some("tok"));
        assert_eq!(cookie(&h, "missing"), None);
        let cfg = SessionConfig {
            secure: true,
            same_site_strict: true,
            idle: std::time::Duration::from_secs(1),
            max_lifetime: std::time::Duration::from_secs(1),
        };
        let v = set_cookie(&cfg, "sp_sid", "x", 60, false);
        assert_eq!(
            v.to_str().unwrap(),
            "sp_sid=x; Path=/; HttpOnly; SameSite=Strict; Max-Age=60; Secure"
        );
    }
}
