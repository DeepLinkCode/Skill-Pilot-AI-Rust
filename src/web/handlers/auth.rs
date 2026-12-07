//! Sign-in, sign-out, local demo profiles, themes and the account-level actions.

use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use subtle::ConstantTimeEq;

use super::{Req, form, theme_cookie};
use crate::app::demo;
use crate::apperr::AppError;
use crate::auth::{FLOW_TTL, Identity, match_account, safe_return_to};
use crate::config::AuthMode;
use crate::profile::{self, Input};
use crate::web::AppState;
use crate::web::middleware::ClientInfo;
use crate::web::respond::{Ctx, html, redirect};
use crate::web::session::{
    LOGIN_COOKIE, SESSION_COOKIE, SessionToken, THEME_COOKIE, clear_cookie, cookie, set_cookie,
};
use crate::web::views::layout::{LoginData, Notice, login};
use crate::web::{CurrentUser, views};

/// The only texts shown on the sign-in page; query values are keys, never free text.
fn login_message(key: &str) -> Notice {
    let (level, text) = match key {
        "expired" => ("info", "Your session expired. Please sign in again."),
        "signed_out" => ("info", "You have been signed out."),
        "cancelled" => (
            "info",
            "Sign-in was cancelled. You can try again whenever you are ready.",
        ),
        "denied" => (
            "error",
            "Your account is not allowed to sign in to SkillPilot AI.",
        ),
        "state" => (
            "error",
            "That sign-in link has expired or was already used. Please start again.",
        ),
        "failed" => ("error", "We could not complete sign-in. Please try again."),
        "provider" => (
            "error",
            "The sign-in service is unreachable right now. Please try again in a moment.",
        ),
        "deleted" => ("info", "Your SkillPilot data was deleted."),
        _ => ("", ""),
    };
    Notice { level, text }
}

fn public_origin(st: &AppState, info: Option<&ClientInfo>) -> String {
    match info {
        Some(c) if st.app.config.origin_allowed(&c.origin) => c.origin.clone(),
        _ => st.app.config.base_url.clone(),
    }
}

fn login_redirect(h: &HeaderMap, msg: &str) -> Response {
    redirect(
        h,
        &if msg.is_empty() {
            "/login".into()
        } else {
            format!("/login?m={msg}")
        },
    )
}

pub async fn login_page(State(st): State<AppState>, req: Request) -> Response {
    if req.extensions().get::<CurrentUser>().is_some() {
        return Redirect::to("/").into_response();
    }
    let uri = req.uri();
    let d = LoginData {
        theme: theme_cookie(req.headers()),
        local: st.app.config.auth.mode == AuthMode::Local,
        next: safe_return_to(&super::query_param(uri, "next")),
        notice: login_message(&super::query_param(uri, "m")),
    };
    let code = if d.notice.level == "error" {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::OK
    };
    html(code, login(&d))
}

/// Starts Authorization Code + PKCE: stores state, nonce and verifier server-side, binds the
/// state to this browser with a short-lived cookie and redirects to Universal Login.
pub async fn start_login(State(st): State<AppState>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let body = axum::body::to_bytes(body, crate::web::MAX_BODY)
        .await
        .unwrap_or_default();
    let f = form(&body);
    let Some(oidc) = &st.app.oidc else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let redirect_uri = format!(
        "{}{}",
        public_origin(&st, parts.extensions.get::<ClientInfo>()),
        st.app.config.auth.callback_path
    );
    let hint = (f.get("screen_hint") == "signup").then_some("signup");
    let (target, flow) = match oidc.auth_code_url(&redirect_uri, f.get("next"), hint).await {
        Ok(x) => x,
        Err(e) => {
            tracing::error!(err = %e, "auth: cannot start login");
            return login_redirect(&parts.headers, "provider");
        }
    };
    if let Err(e) = st.app.auth.save_flow(&flow).await {
        return super::ctx(&parts).fail(e);
    }
    let mut r = Redirect::to(&target).into_response();
    r.headers_mut().append(
        header::SET_COOKIE,
        set_cookie(
            &st.app.config.session,
            LOGIN_COOKIE,
            &flow.state,
            FLOW_TTL.as_secs() as i64,
            true,
        ),
    );
    r
}

/// Finishes the login. Every failure ends on the sign-in page with a generic message; details go
/// to the server log only (never tokens or codes).
pub async fn callback(State(st): State<AppState>, req: Request) -> Response {
    let (parts, _) = req.into_parts();
    let h = &parts.headers;
    let q = |k: &str| super::query_param(&parts.uri, k);
    let clear = clear_cookie(&st.app.config.session, LOGIN_COOKIE);
    let fin = |mut r: Response| {
        r.headers_mut().append(header::SET_COOKIE, clear.clone());
        r
    };
    let state = q("state");
    let bound = cookie(h, LOGIN_COOKIE)
        .is_some_and(|c| !state.is_empty() && bool::from(c.as_bytes().ct_eq(state.as_bytes())));
    if !bound {
        tracing::warn!("auth: callback state missing or not bound to this browser");
        return fin(login_redirect(h, "state"));
    }
    let Ok(flow) = st.app.auth.take_flow(&state).await else {
        tracing::warn!("auth: unknown or expired login flow");
        return fin(login_redirect(h, "state"));
    };
    let err = q("error");
    if !err.is_empty() {
        tracing::info!(error = %truncate(&err, 60), "auth: provider returned error");
        let desc = q("error_description").to_lowercase();
        let m = match err.as_str() {
            "access_denied" if desc.is_empty() || desc.contains("cancel") => "cancelled",
            "access_denied" => "denied",
            "login_required" | "consent_required" | "interaction_required" => "cancelled",
            _ => "failed",
        };
        return fin(login_redirect(h, m));
    }
    let code = q("code");
    if code.is_empty() || code.len() > 2048 {
        return fin(login_redirect(h, "failed"));
    }
    if flow.redirect_uri
        != format!(
            "{}{}",
            public_origin(&st, parts.extensions.get::<ClientInfo>()),
            st.app.config.auth.callback_path
        )
    {
        tracing::warn!("auth: callback origin differs from login origin");
        return fin(login_redirect(h, "state"));
    }
    let Some(oidc) = &st.app.oidc else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let id = match tokio::time::timeout(Duration::from_secs(15), oidc.exchange(&flow, &code)).await
    {
        Ok(Ok(id)) => id,
        Ok(Err(e)) => {
            tracing::warn!(err = %e, "auth: code exchange or token verification failed");
            return fin(login_redirect(h, "failed"));
        }
        Err(_) => return fin(login_redirect(h, "provider")),
    };
    let (uid, created) = match user_for_identity(&st, &id).await {
        Ok(x) => x,
        Err(e) => {
            tracing::error!(err = %e, "auth: cannot map identity to profile");
            return fin(login_redirect(h, "failed"));
        }
    };
    let mut target = flow.return_to.clone();
    if created {
        adopt_theme(&st, h, uid).await;
        target = "/skills?flash=Welcome+to+SkillPilot+AI.+Start+by+adding+your+skills.".into();
        if st.app.profiles.get(uid).await.is_ok_and(|p| p.is_demo) {
            target = "/?flash=Demo+profile+ready".into();
        }
    }
    tracing::info!(user = uid, new_profile = created, "auth: signed in");
    match start_session(&st, h, uid, Redirect::to(&target).into_response()).await {
        Ok(r) => fin(r),
        Err(e) => {
            tracing::error!(err = %e, "auth: cannot create session");
            fin(login_redirect(h, "failed"))
        }
    }
}

/// The linked profile, or a new one on first sign-in (demo accounts get the synthetic profile).
async fn user_for_identity(st: &AppState, id: &Identity) -> Result<(i64, bool), AppError> {
    let a = &st.app;
    match a.auth.user_for(id).await {
        Ok(uid) => return Ok((uid, false)),
        Err(AppError::NotFound) => {}
        Err(e) => return Err(e),
    }
    let p = if match_account(&a.config.demo_accounts, id) {
        demo::create(&a.profiles, &a.goals).await?
    } else {
        a.profiles
            .create(
                Input {
                    display_name: display_name(id),
                    ..Default::default()
                },
                false,
            )
            .await?
    };
    match a.auth.link(p.id, id).await {
        Ok((_, true)) => Ok((p.id, true)),
        // Lost a race with a parallel first login: drop the profile we just made.
        Ok((owner, false)) => {
            let _ = a.profiles.delete(p.id).await;
            Ok((owner, false))
        }
        Err(e) => {
            let _ = a.profiles.delete(p.id).await;
            Err(e)
        }
    }
}

fn display_name(id: &Identity) -> String {
    let mut name = id.name.trim().to_string();
    if name.is_empty() || name.contains('@') {
        name = id.email.split('@').next().unwrap_or("").to_string();
    }
    let name: String = name.trim().chars().take(80).collect();
    if name.is_empty() {
        "Developer".into()
    } else {
        name
    }
}

fn truncate(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Creates a session and sets its cookie; any previous session of this browser is revoked first,
/// so a login always rotates the token (no fixation).
async fn start_session(
    st: &AppState,
    h: &HeaderMap,
    uid: i64,
    mut r: Response,
) -> Result<Response, AppError> {
    let a = &st.app;
    if let Some(old) = cookie(h, SESSION_COOKIE) {
        let _ = a.auth.delete_session(&old).await;
    }
    let (tok, sess) = a
        .auth
        .create_session(uid, a.config.session.idle, a.config.session.max_lifetime)
        .await?;
    let max_age = (sess.expires_at - chrono::Utc::now()).num_seconds().max(0);
    r.headers_mut().append(
        header::SET_COOKIE,
        set_cookie(&a.config.session, SESSION_COOKIE, &tok, max_age, false),
    );
    Ok(r)
}

async fn adopt_theme(st: &AppState, h: &HeaderMap, uid: i64) {
    let t = theme_cookie(h);
    if t != "system" {
        if let Err(e) = st.app.profiles.set_theme(uid, &t).await {
            tracing::warn!(err = %e, "cannot store initial theme");
        }
    }
}

pub async fn logout(State(st): State<AppState>, req: Request) -> Response {
    if let Some(t) = req.extensions().get::<SessionToken>() {
        let _ = st.app.auth.delete_session(&t.0).await;
    }
    let info = req.extensions().get::<ClientInfo>().cloned();
    let mut r = sign_out_redirect(&st, req.headers(), info.as_ref(), "signed_out");
    r.headers_mut().append(
        header::SET_COOKIE,
        clear_cookie(&st.app.config.session, SESSION_COOKIE),
    );
    r
}

fn sign_out_redirect(
    st: &AppState,
    h: &HeaderMap,
    info: Option<&ClientInfo>,
    msg: &str,
) -> Response {
    let Some(oidc) = &st.app.oidc else {
        return login_redirect(h, msg);
    };
    let origin = public_origin(st, info);
    let path = url::Url::parse(&st.app.config.auth.logout_url)
        .map(|u| u.path().to_string())
        .unwrap_or_else(|_| "/".into());
    let return_to = format!("{origin}{path}?m={msg}");
    redirect(h, &oidc.logout_url(&return_to))
}

pub async fn start_demo(State(st): State<AppState>, req: Request) -> Response {
    let h = req.headers().clone();
    let c = Ctx {
        path: req.uri().path().into(),
        method: req.method().clone(),
        headers: h.clone(),
        theme: theme_cookie(&h),
    };
    let p = match demo::create(&st.app.profiles, &st.app.goals).await {
        Ok(p) => p,
        Err(e) => return c.fail(e),
    };
    adopt_theme(&st, &h, p.id).await;
    start_session(&st, &h, p.id, redirect(&h, "/?flash=Demo+profile+ready"))
        .await
        .unwrap_or_else(|e| c.fail(e))
}

pub async fn start_profile(
    State(st): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let c = Ctx {
        path: "/start".into(),
        method: axum::http::Method::POST,
        headers: headers.clone(),
        theme: theme_cookie(&headers),
    };
    let f = form(&body);
    let p = match st
        .app
        .profiles
        .create(
            Input {
                display_name: f.get("display_name").into(),
                ..Default::default()
            },
            false,
        )
        .await
    {
        Ok(p) => p,
        Err(e) => return c.fail(e),
    };
    adopt_theme(&st, &headers, p.id).await;
    start_session(
        &st,
        &headers,
        p.id,
        redirect(&headers, "/skills?flash=Profile+created.+Add+your+skills"),
    )
    .await
    .unwrap_or_else(|e| c.fail(e))
}

/// Stores the theme on the profile (signed in) and in a cookie (signed-out pages).
pub async fn set_theme(State(st): State<AppState>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let body = axum::body::to_bytes(body, crate::web::MAX_BODY)
        .await
        .unwrap_or_default();
    let t = form(&body).get("theme").to_string();
    let c = super::ctx(&parts);
    if !profile::valid_theme(&t) {
        return c.fail(AppError::invalid("theme", "choose light, dark or system"));
    }
    if let Some(u) = parts.extensions.get::<CurrentUser>() {
        if let Err(e) = st.app.profiles.set_theme(u.id, &t).await {
            return c.fail(e);
        }
    }
    let mut r = crate::web::respond::back(&parts.headers, "/", "");
    r.headers_mut().append(
        header::SET_COOKIE,
        set_cookie(
            &st.app.config.session,
            THEME_COOKIE,
            &t,
            365 * 24 * 3600,
            true,
        ),
    );
    r
}

/// Deletes the user's own profile and everything that belongs to it, then signs out.
pub async fn delete_profile(r: Req, info: axum::Extension<ClientInfo>, body: Bytes) -> Response {
    if form(&body).get("confirm") != "DELETE" {
        return r.fail(AppError::invalid("confirm", "type DELETE to confirm"));
    }
    if let Err(e) = r.app().profiles.delete(r.uid).await {
        return r.fail(e);
    }
    let mut res = sign_out_redirect(&r.st, &r.ctx.headers, Some(&info.0), "deleted");
    res.headers_mut().append(
        header::SET_COOKIE,
        clear_cookie(&r.app().config.session, SESSION_COOKIE),
    );
    res
}

/// A fresh synthetic profile for a demo account; the old one is kept, detached from the identity.
pub async fn reset_demo(r: Req) -> Response {
    let a = r.app();
    let cur = match a.profiles.get(r.uid).await {
        Ok(p) => p,
        Err(e) => return r.fail(e),
    };
    if !cur.is_demo {
        return r.fail(AppError::invalid("demo", "only demo accounts can be reset"));
    }
    let p = match demo::create(&a.profiles, &a.goals).await {
        Ok(p) => p,
        Err(e) => return r.fail(e),
    };
    if a.config.auth.mode == AuthMode::Auth0 {
        if let Err(e) = a.auth.relink(cur.id, p.id).await {
            let _ = a.profiles.delete(p.id).await;
            return r.fail(e);
        }
    }
    let to = redirect(&r.ctx.headers, "/?flash=Demo+profile+reset");
    start_session(&r.st, &r.ctx.headers, p.id, to)
        .await
        .unwrap_or_else(|e| r.fail(e))
}

pub async fn shared_roadmap(
    State(st): State<AppState>,
    axum::extract::Path(token): axum::extract::Path<String>,
    headers: HeaderMap,
) -> Response {
    let theme = theme_cookie(&headers);
    let Ok((owner, show_name)) = st.app.shares.resolve(&token).await else {
        return crate::web::respond::error_page(
            &theme,
            StatusCode::NOT_FOUND,
            "This share link does not exist or was revoked.",
        );
    };
    let path = match st.app.roadmaps.active(owner).await {
        Ok(p) => p,
        Err(AppError::NotFound) => {
            return crate::web::respond::error_page(
                &theme,
                StatusCode::NOT_FOUND,
                "This learner has no active roadmap right now.",
            );
        }
        Err(e) => {
            let (code, msg) = crate::web::respond::status_for(&e, "/share");
            return crate::web::respond::error_page(&theme, code, &msg);
        }
    };
    let name = if show_name {
        st.app
            .profiles
            .get(owner)
            .await
            .map(|p| p.display_name)
            .unwrap_or_default()
    } else {
        String::new()
    };
    html(
        StatusCode::OK,
        views::roadmap::shared_roadmap(&theme, &path, &name),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_names_avoid_emails() {
        let id = |name: &str, email: &str| Identity {
            name: name.into(),
            email: email.into(),
            ..Default::default()
        };
        assert_eq!(display_name(&id("Ada Lovelace", "a@b.c")), "Ada Lovelace");
        assert_eq!(display_name(&id("ada@b.c", "ada@b.c")), "ada");
        assert_eq!(display_name(&id("", "")), "Developer");
    }

    #[test]
    fn unknown_login_keys_show_nothing() {
        assert_eq!(login_message("<script>").text, "");
        assert_eq!(login_message("state").level, "error");
    }
}
