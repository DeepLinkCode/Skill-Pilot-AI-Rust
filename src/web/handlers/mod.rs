//! Request handlers. Each one takes the user ID from the session only and calls the same domain
//! services the agent's tools use.

mod auth;
mod mentor;
mod pages;
mod settings;

pub use auth::*;
pub use mentor::*;
pub use pages::*;
pub use settings::*;

use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

use super::respond::{Ctx, Form, error_page, html, is_api, with_toast};
use super::session::{THEME_COOKIE, cookie};
use super::views::layout::{AiStatus, Chrome};
use super::{AppState, CurrentUser};
use crate::apperr::{AppError, AppResult};
use crate::config::AuthMode;
use crate::llm::FailureMode;

/// Everything a page handler needs: state, the signed-in user and the request context.
pub struct Req {
    pub st: AppState,
    pub uid: i64,
    pub ctx: Ctx,
    pub uri: Uri,
}

impl FromRequestParts<AppState> for Req {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, Self::Rejection> {
        let uid = parts
            .extensions
            .get::<CurrentUser>()
            .map(|u| u.id)
            .ok_or_else(|| StatusCode::UNAUTHORIZED.into_response())?;
        Ok(Req {
            st: st.clone(),
            uid,
            ctx: ctx(parts),
            uri: parts.uri.clone(),
        })
    }
}

pub fn ctx(parts: &Parts) -> Ctx {
    Ctx {
        path: parts.uri.path().to_string(),
        method: parts.method.clone(),
        headers: parts.headers.clone(),
        theme: theme_cookie(&parts.headers),
    }
}

pub fn theme_cookie(h: &HeaderMap) -> String {
    cookie(h, THEME_COOKIE)
        .filter(|t| crate::profile::valid_theme(t))
        .unwrap_or_else(|| "system".into())
}

impl Req {
    pub fn app(&self) -> &crate::app::App {
        &self.st.app
    }

    pub fn htmx(&self) -> bool {
        self.ctx.htmx()
    }

    pub fn fail(&self, e: AppError) -> Response {
        self.ctx.fail(e)
    }

    pub fn query(&self, key: &str) -> String {
        query_param(&self.uri, key)
    }

    /// Page chrome: the profile, AI badge, flash message and avatar.
    pub async fn chrome(&self, title: &str, active: &'static str) -> AppResult<Chrome> {
        let a = self.app();
        let user = a.profiles.get(self.uid).await?;
        let mut c = Chrome {
            title: title.into(),
            active,
            flash: truncate(&self.query("flash"), 200),
            ai: self.ai_status(&user.failure_mode).await,
            user,
            ..Default::default()
        };
        if a.config.auth.mode == AuthMode::Auth0 {
            if let Ok(id) = a.auth.identity_of(self.uid).await {
                c.avatar = crate::auth::avatar_url(&id);
                c.email = id.email;
            }
        }
        Ok(c)
    }

    pub async fn ai_status(&self, failure_mode: &str) -> AiStatus {
        let mut ai = AiStatus::default();
        if let Some(m) = self.app().primary_model().await {
            ai.configured = true;
            ai.name = m;
        }
        if let Some(m) = FailureMode::parse(failure_mode).filter(|m| *m != FailureMode::None) {
            ai.simulated = true;
            ai.failure_mode = m.as_str().into();
            ai.failure_label = m.label().into();
        }
        ai
    }

    /// HTMX: the fragment with a toast. Plain forms: back to the referring page with a flash.
    pub fn after(&self, fallback: &str, msg: &str, fragment: Response) -> Response {
        if self.htmx() {
            with_toast(fragment, msg)
        } else {
            super::respond::back(&self.ctx.headers, fallback, msg)
        }
    }
}

pub fn truncate(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

pub fn query_param(uri: &Uri, key: &str) -> String {
    uri.query()
        .and_then(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.into_owned())
        })
        .unwrap_or_default()
}

pub fn path_id(s: &str) -> AppResult<i64> {
    s.parse::<i64>()
        .ok()
        .filter(|v| *v > 0)
        .ok_or(AppError::NotFound)
}

pub fn form(body: &Bytes) -> Form {
    Form::parse(body)
}

pub fn asset(content_type: &'static str, body: &'static [u8]) -> Response {
    (
        [(header::CONTENT_TYPE, HeaderValue::from_static(content_type))],
        body,
    )
        .into_response()
}

pub fn ok_html(m: maud::Markup) -> Response {
    html(StatusCode::OK, m)
}

pub async fn health(State(st): State<AppState>) -> Response {
    let ok = tokio::time::timeout(
        Duration::from_secs(2),
        sqlx::query("SELECT 1").execute(&st.app.pool),
    )
    .await
    .map(|r| r.is_ok())
    .unwrap_or(false);
    if !ok {
        tracing::error!("health: database ping failed");
    }
    let (code, status, db) = if ok {
        (StatusCode::OK, "ok", "ok")
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "degraded", "unavailable")
    };
    (
        code,
        [(header::CACHE_CONTROL, "no-store")],
        axum::Json(serde_json::json!({ "status": status, "database": db })),
    )
        .into_response()
}

pub async fn not_found(uri: Uri, headers: HeaderMap) -> Response {
    if is_api(uri.path()) {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": "Not found." })),
        )
            .into_response();
    }
    error_page(
        &theme_cookie(&headers),
        StatusCode::NOT_FOUND,
        "The page you are looking for does not exist.",
    )
}
