//! HTTP presentation layer: routing, middleware, handlers and views. Domain modules never import it.

pub mod handlers;
pub mod middleware;
pub mod respond;
pub mod session;
pub mod views;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::middleware::{from_fn, from_fn_with_state};
use axum::routing::{get, post};
use sha2::{Digest, Sha256};
use tower_http::timeout::TimeoutLayer;

use crate::app::App;
use crate::config::AuthMode;
use handlers as h;
use middleware::RateLimiter;

/// Request bodies are capped; assignment submissions are the largest legitimate payload.
pub const MAX_BODY: usize = 64 << 10;

#[derive(Clone)]
pub struct AppState {
    pub app: App,
    pub login_limit: Arc<RateLimiter>,
    pub llm_limit: Arc<RateLimiter>,
}

/// The signed-in user's ID, from the server-side session only.
#[derive(Clone, Copy, Debug)]
pub struct CurrentUser {
    pub id: i64,
}

pub const HTMX_JS: &[u8] = include_bytes!("../../static/js/htmx.min.js");
pub const APP_JS: &[u8] = include_bytes!("../../static/js/app.js");
pub const APP_CSS: &[u8] = include_bytes!("../../static/css/app.css");
pub const LOGO_SVG: &[u8] = include_bytes!("../../static/img/logo.svg");

fn asset_version() -> String {
    let mut h = Sha256::new();
    for b in [HTMX_JS, APP_JS, APP_CSS, LOGO_SVG] {
        h.update(b);
    }
    hex::encode(&h.finalize()[..6])
}

pub fn router(app: App) -> Router {
    let _ = views::layout::ASSET_VERSION.set(asset_version());
    let cfg = app.config.clone();
    let st = AppState {
        login_limit: Arc::new(RateLimiter::new(cfg.login_rate_per_minute)),
        llm_limit: Arc::new(RateLimiter::new(cfg.llm_rate_per_minute)),
        app,
    };
    let page_timeout = TimeoutLayer::with_status_code(
        axum::http::StatusCode::GATEWAY_TIMEOUT,
        Duration::from_secs(20),
    );
    let llm_timeout = TimeoutLayer::with_status_code(
        axum::http::StatusCode::GATEWAY_TIMEOUT,
        cfg.llm.timeout * 4 + Duration::from_secs(10),
    );

    let static_routes = Router::new()
        .route(
            "/static/js/htmx.min.js",
            get(|| async { h::asset("text/javascript; charset=utf-8", HTMX_JS) }),
        )
        .route(
            "/static/js/app.js",
            get(|| async { h::asset("text/javascript; charset=utf-8", APP_JS) }),
        )
        .route(
            "/static/css/app.css",
            get(|| async { h::asset("text/css; charset=utf-8", APP_CSS) }),
        )
        .route(
            "/static/img/logo.svg",
            get(|| async { h::asset("image/svg+xml", LOGO_SVG) }),
        )
        .layer(from_fn(middleware::cache_static));

    let share = Router::new()
        .route("/share/{token}", get(h::shared_roadmap))
        .layer(from_fn_with_state(st.clone(), middleware::login_limit))
        .layer(from_fn(middleware::no_index))
        .layer(from_fn(middleware::no_store));

    let mut login_limited = Router::new();
    login_limited = if cfg.auth.mode == AuthMode::Auth0 {
        login_limited.route("/login", post(h::start_login))
    } else {
        login_limited
            .route("/demo", post(h::start_demo))
            .route("/start", post(h::start_profile))
    };
    let mut public = Router::new()
        .route("/login", get(h::login_page))
        .route("/theme", post(h::set_theme))
        .route("/logout", post(h::logout))
        .merge(login_limited.layer(from_fn_with_state(st.clone(), middleware::login_limit)));
    if cfg.auth.mode == AuthMode::Auth0 {
        // The callback needs no limit: it only succeeds with a single-use state bound to this browser.
        public = public.route(&cfg.auth.callback_path, get(h::callback));
    }
    let public = public
        .layer(page_timeout)
        .layer(from_fn(middleware::no_store))
        .layer(from_fn_with_state(st.clone(), session::load));

    let pages = Router::new()
        .route("/", get(h::overview))
        .route("/skills", get(h::skills_page).post(h::save_skill))
        .route("/skills/{skill_id}/delete", post(h::delete_skill))
        .route("/skills/import/preview", post(h::import_preview))
        .route("/skills/import", post(h::import_skills))
        .route("/profile", post(h::save_profile))
        .route("/profile/delete", post(h::delete_profile))
        .route("/intel", get(h::intel_page))
        .route("/goals", post(h::create_goal))
        .route("/goals/activate", post(h::activate_template))
        .route("/goals/switch", post(h::switch_goal))
        .route("/goals/{goal_id}/requirements", post(h::set_requirement))
        .route(
            "/goals/{goal_id}/requirements/{skill_id}/delete",
            post(h::delete_requirement),
        )
        .route("/roadmap", get(h::roadmap_page))
        .route("/roadmap/build", post(h::build_roadmap))
        .route("/roadmap/export.md", get(h::export_markdown))
        .route("/roadmap/export.ics", get(h::export_ics))
        .route("/roadmap/share", post(h::create_share))
        .route("/roadmap/share/revoke", post(h::revoke_share))
        .route("/steps/{step_id}/status", post(h::step_status))
        .route("/steps/{step_id}/move", post(h::move_step))
        .route("/steps/{step_id}/accept-level", post(h::accept_level))
        .route("/progress", get(h::progress_page))
        .route("/library", get(h::library_page))
        .route("/mentor", get(h::mentor_page))
        .route("/mentor/clear", post(h::clear_mentor))
        .route(
            "/mentor/actions/{action_id}/approve",
            post(h::approve_action),
        )
        .route("/mentor/actions/{action_id}/reject", post(h::reject_action))
        .route("/settings", get(h::settings_page))
        .route("/settings/simulate", post(h::set_failure_mode))
        .route("/settings/ai", get(h::ai_settings_page))
        .route("/settings/ai/providers", post(h::save_ai_provider))
        .route(
            "/settings/ai/providers/{provider_id}/delete",
            post(h::delete_ai_provider),
        )
        .route("/settings/ai/chain", post(h::save_ai_chain))
        .route("/settings/demo-reset", post(h::reset_demo))
        .route("/api/v1/profile", get(h::api_profile))
        .route("/api/v1/gaps", get(h::api_gaps))
        .route("/api/v1/roadmap", get(h::api_roadmap))
        .layer(page_timeout);

    // LLM-backed endpoints get a longer budget and a per-user rate limit.
    let llm_routes = Router::new()
        .route("/mentor", post(h::send_mentor))
        .route("/mentor/stream", post(h::stream_mentor))
        .route("/api/v1/mentor", post(h::api_mentor))
        .route("/steps/{step_id}/submit", post(h::submit_assignment))
        .route("/library/{step_id}/guide", post(h::generate_guide))
        .route(
            "/settings/ai/providers/{provider_id}/models",
            post(h::ai_models),
        )
        .route("/settings/ai/test", post(h::test_ai_model))
        .layer(from_fn_with_state(st.clone(), middleware::llm_limit))
        .layer(llm_timeout);

    let private = pages
        .merge(llm_routes)
        .layer(from_fn_with_state(st.clone(), session::require_user))
        .layer(from_fn(middleware::no_store))
        .layer(from_fn_with_state(st.clone(), session::load));

    Router::new()
        .route("/healthz", get(h::health))
        .merge(static_routes)
        .merge(share)
        .merge(public)
        .merge(private)
        .fallback(h::not_found)
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .layer(from_fn_with_state(st.clone(), middleware::cross_origin))
        .layer(from_fn_with_state(st.clone(), middleware::enforce_origin))
        .layer(from_fn(middleware::security_headers))
        .layer(from_fn(middleware::log_requests))
        .layer(from_fn_with_state(st.clone(), middleware::client_info))
        .with_state(st)
}
