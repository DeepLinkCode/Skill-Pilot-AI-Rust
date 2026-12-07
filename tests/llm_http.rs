//! The LLM adapters against an in-process HTTP server: retries, classification, key handling.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::{Router, http::HeaderMap, http::StatusCode, response::IntoResponse, routing::post};
use skillpilot::llm::anthropic::{Anthropic, AnthropicConfig};
use skillpilot::llm::openai::{OpenAi, OpenAiConfig};
use skillpilot::llm::{Kind, Message, Provider, Request, Role, Tuning};

async fn serve(app: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}/v1")
}

fn tuning() -> Tuning {
    Tuning {
        timeout: Duration::from_secs(2),
        max_retries: 2,
        base_backoff: Duration::from_millis(5),
    }
}

fn req() -> Request {
    Request {
        messages: vec![Message::new(Role::User, "hi")],
        ..Default::default()
    }
}

#[tokio::test]
async fn openai_retries_transient_then_succeeds_and_sends_bearer() {
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |headers: HeaderMap| {
            let h = h.clone();
            async move {
                assert_eq!(headers["authorization"], "Bearer sk-test");
                if h.fetch_add(1, Ordering::SeqCst) == 0 {
                    return (StatusCode::SERVICE_UNAVAILABLE, "{\"error\":{\"message\":\"overloaded\"}}").into_response();
                }
                axum::Json(serde_json::json!({"model":"m1","choices":[{"message":{"content":"hello","tool_calls":[{"id":"c","type":"function","function":{"name":"get_progress","arguments":""}}]}}]})).into_response()
            }
        }),
    );
    let base = serve(app).await;
    let p = OpenAi::new(
        OpenAiConfig {
            base_url: base,
            api_key: "sk-test".into(),
            model: "m1".into(),
            fallback_models: vec![],
            tuning: tuning(),
        },
        reqwest::Client::new(),
    );
    let r = p.generate(req()).await.unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    assert_eq!(r.content, "hello");
    assert_eq!(r.tool_calls[0].arguments.get(), "{}");
}

#[tokio::test]
async fn openai_auth_error_is_not_retried_and_hides_key() {
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            h.fetch_add(1, Ordering::SeqCst);
            async {
                (
                    StatusCode::UNAUTHORIZED,
                    "{\"error\":{\"message\":\"invalid key\"}}",
                )
            }
        }),
    );
    let p = OpenAi::new(
        OpenAiConfig {
            base_url: serve(app).await,
            api_key: "sk-secret".into(),
            model: "m".into(),
            fallback_models: vec![],
            tuning: tuning(),
        },
        reqwest::Client::new(),
    );
    let e = p.generate(req()).await.unwrap_err();
    assert_eq!(
        (e.kind, e.status, hits.load(Ordering::SeqCst)),
        (Kind::Auth, 401, 1)
    );
    assert!(!e.to_string().contains("sk-secret"));
    assert!(!p.name().contains("sk-secret"));
}

#[tokio::test]
async fn openai_moves_to_fallback_model_when_primary_is_down() {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|body: String| async move {
            if body.contains("\"model\":\"primary\"") {
                (StatusCode::SERVICE_UNAVAILABLE, "down".to_string()).into_response()
            } else {
                axum::Json(serde_json::json!({"choices":[{"message":{"content":"from fallback"}}]}))
                    .into_response()
            }
        }),
    );
    let p = OpenAi::new(
        OpenAiConfig {
            base_url: serve(app).await,
            api_key: String::new(),
            model: "primary".into(),
            fallback_models: vec!["backup".into()],
            tuning: tuning(),
        },
        reqwest::Client::new(),
    );
    let r = p.generate(req()).await.unwrap();
    assert_eq!(
        (r.content.as_str(), r.model.as_str()),
        ("from fallback", "backup")
    );
}

#[tokio::test]
async fn openai_timeout_is_classified() {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            tokio::time::sleep(Duration::from_secs(3)).await;
            "late"
        }),
    );
    let mut t = tuning();
    t.timeout = Duration::from_millis(200);
    t.max_retries = 0;
    let p = OpenAi::new(
        OpenAiConfig {
            base_url: serve(app).await,
            api_key: String::new(),
            model: "m".into(),
            fallback_models: vec![],
            tuning: t,
        },
        reqwest::Client::new(),
    );
    assert_eq!(p.generate(req()).await.unwrap_err().kind, Kind::Timeout);
}

#[tokio::test]
async fn anthropic_maps_tool_use_and_overload() {
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let app = Router::new().route(
        "/v1/messages",
        post(move |headers: HeaderMap| {
            let h = h.clone();
            async move {
                assert_eq!(headers["x-api-key"], "ak");
                assert_eq!(headers["anthropic-version"], "2023-06-01");
                if h.fetch_add(1, Ordering::SeqCst) == 0 {
                    return (StatusCode::from_u16(529).unwrap(), "{\"error\":{\"message\":\"overloaded\"}}").into_response();
                }
                axum::Json(serde_json::json!({"model":"claude","content":[{"type":"text","text":"ok"},{"type":"tool_use","id":"t1","name":"get_progress","input":{"include_steps":true}}],"stop_reason":"tool_use"})).into_response()
            }
        }),
    );
    let p = Anthropic::new(
        AnthropicConfig {
            base_url: serve(app).await,
            api_key: "ak".into(),
            model: "claude".into(),
            tuning: tuning(),
        },
        reqwest::Client::new(),
    );
    let r = p.generate(req()).await.unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    assert_eq!(r.tool_calls[0].name, "get_progress");
    assert_eq!(r.tool_calls[0].arguments.get(), r#"{"include_steps":true}"#);
}
