//! Settings: the failure lab and admin-managed AI providers.

use axum::body::Bytes;
use axum::extract::Path as UrlPath;
use axum::response::Response;

use super::{Req, form, ok_html, path_id};
use crate::aisettings::{ChainItem, MAX_CHAIN, ModelsError, ProviderInput};
use crate::apperr::AppError;
use crate::auth::match_account;
use crate::config::AuthMode;
use crate::llm::{self, FailureMode};
use crate::web::views::mentor as mviews;

macro_rules! tri {
    ($r:expr, $e:expr) => {
        match $e {
            Ok(v) => v,
            Err(err) => return $r.fail(err.into()),
        }
    };
}

async fn settings_markup(r: &Req) -> Result<maud::Markup, AppError> {
    let c = r.chrome("Settings", "settings").await?;
    let stats = r.app().mentor.stats(r.uid).await.unwrap_or_default();
    let cfg = r.app().live_summary().await;
    Ok(mviews::settings(&c, &c.user, &stats, &cfg))
}

pub async fn settings_page(r: Req) -> Response {
    ok_html(tri!(r, settings_markup(&r).await))
}

/// Switches the per-user failure lab: mode=<FailureMode>, or the legacy on=true|false.
pub async fn set_failure_mode(r: Req, body: Bytes) -> Response {
    let f = form(&body);
    let raw = f.get("mode");
    let mode = if raw.is_empty() {
        if f.get("on") == "true" {
            FailureMode::Unavailable
        } else {
            FailureMode::None
        }
    } else {
        match FailureMode::parse(raw) {
            Some(m) => m,
            None => return r.fail(AppError::invalid("mode", "unknown failure mode")),
        }
    };
    tri!(
        r,
        r.app()
            .profiles
            .set_failure_mode(r.uid, mode.as_str())
            .await
    );
    let msg = if mode == FailureMode::None {
        "LLM failure simulation off".to_string()
    } else {
        format!(
            "Simulating: {} — mentor and evaluator will fall back",
            mode.label()
        )
    };
    if !r.htmx() {
        return crate::web::respond::back(&r.ctx.headers, "/settings", &msg);
    }
    r.after(
        "/settings",
        &msg,
        ok_html(tri!(r, settings_markup(&r).await)),
    )
}

/// Everyone in local development; otherwise identities in ADMIN_ACCOUNTS.
async fn is_admin(r: &Req) -> bool {
    let a = r.app();
    if a.config.auth.mode != AuthMode::Auth0 {
        return true;
    }
    a.auth
        .identity_of(r.uid)
        .await
        .map(|id| match_account(&a.config.admin_accounts, &id))
        .unwrap_or(false)
}

async fn require_admin(r: &Req) -> Result<(), AppError> {
    if is_admin(r).await {
        Ok(())
    } else {
        Err(AppError::conflict(
            "only administrators can change the AI provider",
        ))
    }
}

async fn ai_markup(r: &Req) -> Result<maud::Markup, AppError> {
    let a = r.app();
    let c = r.chrome("AI providers", "settings").await?;
    let env = a.config_summary();
    let get = |k: &str| {
        env.iter()
            .find(|(n, _)| *n == k)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    let d = mviews::AiSettingsData {
        admin: is_admin(r).await,
        stored: a.ai.configured().await,
        providers: a.ai.providers().await?,
        chain: a.ai.chain().await?,
        env_model: get("Model"),
        env_fallbacks: get("Fallback models"),
    };
    Ok(mviews::ai_settings(&c, &d))
}

pub async fn ai_settings_page(r: Req) -> Response {
    ok_html(tri!(r, ai_markup(&r).await))
}

async fn after_ai(r: &Req, msg: &str) -> Response {
    if !r.htmx() {
        return crate::web::respond::back(&r.ctx.headers, "/settings/ai", msg);
    }
    r.after("/settings/ai", msg, ok_html(tri!(r, ai_markup(r).await)))
}

pub async fn save_ai_provider(r: Req, body: Bytes) -> Response {
    tri!(r, require_admin(&r).await);
    let f = form(&body);
    let id = f.get("id").parse::<i64>().unwrap_or(0);
    let mut input = ProviderInput {
        name: f.get("name").into(),
        api: f.get("api").into(),
        base_url: f.get("base_url").into(),
        api_key: f.get("api_key").into(),
        clear_key: f.get("clear_key") == "on",
    };
    tri!(r, input.validate(r.app().config.production()));
    tri!(r, r.app().ai.save_provider(id, &input).await);
    tracing::info!(provider = %input.name, api = %input.api, by = r.uid, "ai provider saved");
    after_ai(&r, &format!("Provider {} saved", input.name)).await
}

pub async fn delete_ai_provider(r: Req, UrlPath(id): UrlPath<String>) -> Response {
    tri!(r, require_admin(&r).await);
    let id = tri!(r, path_id(&id));
    tri!(r, r.app().ai.delete_provider(id).await);
    after_ai(&r, "Provider removed").await
}

pub async fn save_ai_chain(r: Req, body: Bytes) -> Response {
    tri!(r, require_admin(&r).await);
    let f = form(&body);
    let items: Vec<ChainItem> = (0..MAX_CHAIN)
        .map(|i| ChainItem {
            provider_id: f.get(&format!("provider_{i}")).parse().unwrap_or(0),
            model: f.get(&format!("model_{i}")).into(),
            ..Default::default()
        })
        .collect();
    tri!(r, r.app().ai.set_chain(&items).await);
    tracing::info!(by = r.uid, "ai model chain saved");
    after_ai(&r, "Model chain saved; it applies to the next request").await
}

/// Fetches the provider's model list into a datalist for the chain inputs.
pub async fn ai_models(r: Req, UrlPath(id): UrlPath<String>) -> Response {
    tri!(r, require_admin(&r).await);
    let id = tri!(r, path_id(&id));
    match r.app().ai.models(id).await {
        Ok(m) => r.after(
            "/settings/ai",
            &format!("{} models found", m.len()),
            ok_html(mviews::model_list(id, &m, "")),
        ),
        Err(ModelsError::App(e)) => r.fail(e),
        Err(ModelsError::Llm(e)) => {
            let msg = llm::user_message(Some(e.kind));
            r.after(
                "/settings/ai",
                &format!("Could not fetch models: {msg}"),
                ok_html(mviews::model_list(id, &[], msg)),
            )
        }
    }
}

pub async fn test_ai_model(r: Req, body: Bytes) -> Response {
    tri!(r, require_admin(&r).await);
    let f = form(&body);
    let id = f.get("provider_id").parse::<i64>().unwrap_or(0);
    let model = f.get("model").trim().to_string();
    if id == 0 || model.is_empty() {
        return r.fail(AppError::invalid("model", "choose a provider and a model"));
    }
    let start = std::time::Instant::now();
    let res = r.app().ai.test(id, &model).await;
    let took = format!("{}ms", start.elapsed().as_millis());
    match res {
        Ok((resp, _)) => {
            let shown = if resp.model.is_empty() {
                model.clone()
            } else {
                resp.model.clone()
            };
            ok_html(mviews::test_panel(
                &shown,
                &took,
                &super::truncate(&resp.content, 120),
                "",
            ))
        }
        Err(ModelsError::App(e)) => r.fail(e),
        Err(ModelsError::Llm(e)) => ok_html(mviews::test_panel(
            &model,
            &took,
            "",
            &format!("{} ({})", llm::user_message(Some(e.kind)), e.kind.as_str()),
        )),
    }
}
