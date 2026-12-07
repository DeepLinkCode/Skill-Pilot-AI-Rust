//! The full HTTP stack (router, middleware, sessions, handlers) against a scratch database.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use skillpilot::app::{self, App};
use skillpilot::config::Config;
use skillpilot::{llm, testdb, web};
use tower::ServiceExt;

async fn router() -> Option<(Router, testdb::TestDb)> {
    let db = testdb::provision().await?;
    let g = app::reference_data(&db.pool).await.unwrap();
    let cfg = Config::load(|k| match k {
        "SESSION_SECRET" => Some("http-test-secret-http-test-secret".into()),
        "APP_BASE_URL" => Some("http://localhost:8080".into()),
        _ => None,
    })
    .unwrap();
    let a = App::new(cfg, db.pool.clone(), g, Arc::new(llm::Disabled), false).unwrap();
    Some((web::router(a), db))
}

async fn send(r: &Router, req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, String) {
    let res = r.clone().oneshot(req).await.unwrap();
    let (p, b) = res.into_parts();
    (
        p.status,
        p.headers,
        String::from_utf8_lossy(&b.collect().await.unwrap().to_bytes()).into_owned(),
    )
}

fn get(path: &str, cookie: &str) -> Request<Body> {
    Request::get(path)
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap()
}

fn post(path: &str, cookie: &str, body: &str) -> Request<Body> {
    Request::post(path)
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body.to_string()))
        .unwrap()
}

/// Opens the demo profile and returns its session cookie.
async fn demo(r: &Router) -> String {
    let (code, h, _) = send(r, post("/demo", "", "")).await;
    assert_eq!(code, StatusCode::SEE_OTHER);
    let c = h
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap())
        .find(|v| v.starts_with("sp_sid="))
        .expect("session cookie");
    assert!(c.contains("HttpOnly") && c.contains("SameSite=Lax"));
    c.split(';').next().unwrap().to_string()
}

#[tokio::test]
async fn demo_journey_every_page_and_api() {
    let Some((r, db)) = router().await else {
        return;
    };
    let (code, h, _) = send(&r, get("/roadmap", "")).await;
    assert_eq!(code, StatusCode::SEE_OTHER);
    assert_eq!(h[header::LOCATION], "/login?next=%2Froadmap");
    let (code, _, body) = send(&r, get("/api/v1/profile", "")).await;
    assert_eq!(
        (code, body.contains("authentication required")),
        (StatusCode::UNAUTHORIZED, true)
    );

    let c = demo(&r).await;
    let (code, h, _) = send(&r, post("/roadmap/build", &c, "reason=test")).await;
    assert_eq!(code, StatusCode::SEE_OTHER, "{h:?}");
    for p in [
        "/",
        "/skills",
        "/intel",
        "/roadmap",
        "/progress",
        "/library",
        "/mentor",
        "/settings",
        "/settings/ai",
    ] {
        let (code, h, body) = send(&r, get(p, &c)).await;
        assert_eq!(code, StatusCode::OK, "{p}");
        let csp = h["content-security-policy"].to_str().unwrap();
        assert!(
            csp.contains("script-src 'self'") && csp.contains("style-src 'self'"),
            "{p}"
        );
        assert!(
            !body.contains(" style=") && !body.contains("<script>"),
            "{p} has inline style or script"
        );
        assert_eq!(h[header::CACHE_CONTROL], "no-store");
    }
    let (_, _, body) = send(&r, get("/api/v1/roadmap", &c)).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(v["total"].as_i64().unwrap() > 0);
    let (_, h, body) = send(&r, get("/roadmap/export.ics", &c)).await;
    assert!(
        h[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/calendar")
            && body.contains("BEGIN:VEVENT")
    );
    let (_, _, body) = send(&r, get("/api/v1/gaps", &c)).await;
    assert!(body.contains("coverage_pct"));

    // HTMX mentor turn in fallback mode.
    let mut req = post("/mentor", &c, "message=What+am+I+missing%3F");
    req.headers_mut()
        .insert("hx-request", "true".parse().unwrap());
    let (code, _, body) = send(&r, req).await;
    assert_eq!(code, StatusCode::OK);
    assert!(body.contains("Fallback") && body.contains("coverage"));
    // SSE stream ends with a done event.
    let (code, h, body) = send(&r, post("/mentor/stream", &c, "message=What%27s+next%3F")).await;
    assert_eq!(code, StatusCode::OK);
    assert!(
        h[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    assert!(
        body.contains("event: progress") && body.contains("event: done"),
        "{body}"
    );
    db.drop_db().await;
}

#[tokio::test]
async fn cross_site_posts_forged_cookies_and_foreign_ids_are_rejected() {
    let Some((r, db)) = router().await else {
        return;
    };
    let alice = demo(&r).await;
    let bob = demo(&r).await;
    send(&r, post("/roadmap/build", &alice, "")).await;
    let (_, _, body) = send(&r, get("/api/v1/roadmap", &alice)).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let step = v["steps"][0]["step_id"].as_i64().unwrap();

    let mut cross = post("/profile/delete", &alice, "confirm=DELETE");
    cross
        .headers_mut()
        .insert(header::ORIGIN, "https://evil.example".parse().unwrap());
    cross
        .headers_mut()
        .insert("sec-fetch-site", "cross-site".parse().unwrap());
    assert_eq!(send(&r, cross).await.0, StatusCode::FORBIDDEN);

    let (code, _, _) = send(
        &r,
        post(&format!("/steps/{step}/status"), &bob, "status=skipped"),
    )
    .await;
    assert_eq!(
        code,
        StatusCode::SEE_OTHER,
        "non-HTMX failures redirect back with a flash"
    );
    let mut hx = post(&format!("/steps/{step}/status"), &bob, "status=skipped");
    hx.headers_mut()
        .insert("hx-request", "true".parse().unwrap());
    let (code, h, _) = send(&r, hx).await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    assert!(h["hx-trigger"].to_str().unwrap().contains("error"));

    let (code, _, _) = send(&r, get("/api/v1/profile", "sp_sid=forged")).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);

    let (code, h, _) = send(&r, post("/logout", &alice, "")).await;
    assert_eq!(
        (code, h[header::LOCATION].to_str().unwrap()),
        (StatusCode::SEE_OTHER, "/login?m=signed_out")
    );
    assert_eq!(
        send(&r, get("/api/v1/profile", &alice)).await.0,
        StatusCode::UNAUTHORIZED,
        "revoked token"
    );
    db.drop_db().await;
}

#[tokio::test]
async fn health_static_and_login_page() {
    let Some((r, db)) = router().await else {
        return;
    };
    let (code, _, body) = send(&r, get("/healthz", "")).await;
    assert_eq!(
        (code, body.as_str()),
        (StatusCode::OK, r#"{"database":"ok","status":"ok"}"#)
    );
    let (code, h, _) = send(&r, get("/static/css/app.css?v=1", "")).await;
    assert_eq!(code, StatusCode::OK);
    assert!(
        h[header::CACHE_CONTROL]
            .to_str()
            .unwrap()
            .contains("immutable")
    );
    let (code, _, body) = send(&r, get("/login?m=state&next=//evil.com", "")).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert!(body.contains("already used") && !body.contains("evil.com"));
    let (code, _, body) = send(&r, get("/login?m=%3Cscript%3E", "")).await;
    assert_eq!(code, StatusCode::OK);
    assert!(!body.contains("&lt;script"));
    assert_eq!(send(&r, get("/nope", "")).await.0, StatusCode::NOT_FOUND);
    db.drop_db().await;
}
