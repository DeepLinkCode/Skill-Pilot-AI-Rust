//! Tutorials end to end against a scratch database: research from a local page server, the
//! scripted generation job (validation, copy check, provider failures, retry), progress and
//! the HTTP routes. Nothing reaches the network.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use skillpilot::app::{self, App, demo};
use skillpilot::apperr::AppError;
use skillpilot::config::Config;
use skillpilot::llm::{self, DynProvider, Kind, LlmError, Scripted, ScriptedStep};
use skillpilot::tutorials::{SourceStore, Tutorial};
use skillpilot::{testdb, web};
use tower::ServiceExt;

const PAGE: &str = "<html><head><title>Reference</title></head><body><h1>Reference</h1>
<h2>Getting started</h2><p>Zebra quartz lantern orbit velvet marble harbor cinnamon drifts slowly over the canyon.</p>
<h2>Advanced topics</h2><p>Copper falcon meadow ripple thunder saffron glacier whispers across the silent valley tonight.</p></body></html>";

/// Serves `PAGE` for every path and returns its base URL.
async fn page_server() -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = Router::new().fallback(|| async { ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], PAGE) });
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
}

async fn app_with(provider: DynProvider, pages: &str) -> Option<(App, testdb::TestDb)> {
    let db = testdb::provision().await?;
    let g = app::reference_data(&db.pool).await.unwrap();
    let cfg = Config::load(|k| match k {
        "SESSION_SECRET" => Some("tutorial-test-secret-tutorial-test".into()),
        "APP_BASE_URL" => Some("http://localhost:8080".into()),
        _ => None,
    })
    .unwrap();
    let mut a = App::new(cfg, db.pool.clone(), g, provider, false).unwrap();
    let base = pages.to_string();
    let src = SourceStore::new(db.pool.clone(), reqwest::Client::new()).with_rewrite(Arc::new(move |u: &str| format!("{base}/{}", u.len())));
    a.tutorials = a.tutorials.clone().with_sources(src);
    Some((a, db))
}

fn outline() -> String {
    let ls = |a: &str, b: &str| serde_json::json!([{"title": a, "summary": "first"}, {"title": b, "summary": "second"}]);
    serde_json::json!({
        "introduction": "A complete path through the skill [1].",
        "objectives": ["one", "two", "three"],
        "prerequisites": ["basics"],
        "chapters": [{"title": "Foundations", "lessons": ls("Setup", "Core ideas")}, {"title": "Depth", "lessons": ls("Patterns", "Production")}],
        "further_reading": [1]
    })
    .to_string()
}

/// A valid lesson; `prose` fills every section body (repeated to pass the length checks).
fn lesson(prose: &str) -> String {
    let body = format!("{prose} ").repeat(12);
    let s = serde_json::json!({"heading": "Step", "body": body, "code": "fn main() {}\n", "language": "rust", "code_explanation": "The entry point."});
    let q = serde_json::json!({"question": "Which option is right?", "options": ["right", "wrong", "other"], "answer": 0, "explanation": "Because [1]."});
    serde_json::json!({
        "introduction": "Why this lesson matters.", "objectives": ["learn"], "sections": [s.clone(), s.clone(), s.clone(), s],
        "use_cases": ["real work"], "pitfalls": ["a mistake"], "best_practices": ["a habit"],
        "exercise": {"title": "Build it", "steps": ["do this", "then that"], "hint": "start small"},
        "quiz": [q.clone(), q.clone(), q.clone(), q], "summary": "What you learned.", "sources": [1]
    })
    .to_string()
}

const OWN: &str = "Learners practise each idea by writing small programs, checking results and adjusting one detail per attempt.";
const COPIED: &str = "Zebra quartz lantern orbit velvet marble harbor cinnamon drifts slowly over the canyon.";

fn unavailable() -> ScriptedStep {
    ScriptedStep::err(LlmError::with_status(Kind::Unavailable, 503, "down"))
}

#[tokio::test]
async fn ai_tutorial_rejects_copies_and_failures_then_retries_missing_lessons() {
    let script = Arc::new(Scripted::new(vec![
        ScriptedStep::answer(&outline()).checked(|r| {
            let u = &r.messages[1].content;
            if u.contains("H2: Getting started") { Ok(()) } else { Err("outline prompt lacks the researched headings".into()) }
        }),
        ScriptedStep::answer(&lesson(OWN)),
        // Lesson 2 copies its source twice (first reply and the retry): rejected.
        ScriptedStep::answer(&lesson(COPIED)),
        ScriptedStep::answer(&lesson(COPIED)),
        // Lessons 3 and 4: the provider is down.
        unavailable(),
        unavailable(),
        // Retry: the three missing lessons.
        ScriptedStep::answer(&lesson(OWN)),
        ScriptedStep::answer(&lesson(OWN)),
        ScriptedStep::answer(&lesson(OWN)),
    ]));
    let pages = page_server().await;
    let Some((a, db)) = app_with(script.clone(), &pages).await else {
        return;
    };
    let u = demo::create(&a.profiles, &a.goals).await.unwrap();
    let path = a.roadmaps.build(u.id, "x").await.unwrap();
    let st = &path.steps[0];

    let t = a.tutorials.build_now(u.id, st, false).await.unwrap();
    assert_eq!(t.status, "partial");
    assert_eq!(t.source, "llm");
    assert!(t.sources.iter().any(|c| c.read), "references were read");
    let kinds: Vec<(&str, &str)> = t.lessons.iter().map(|l| (l.status.as_str(), l.error_kind.as_str())).collect();
    assert_eq!(kinds, [("ready", ""), ("failed", "copied"), ("failed", "unavailable"), ("failed", "unavailable")]);
    assert!(a.tutorials.lesson(&t, 1).await.unwrap().body.is_none(), "failed lessons have no body");

    // Progress on the ready lesson; failed lessons cannot be read or completed.
    a.tutorials.visit(u.id, &t, 0).await.unwrap();
    assert!(matches!(a.tutorials.set_complete(u.id, &t, 1, true).await, Err(AppError::Conflict(_))));
    let q = a.tutorials.submit_quiz(u.id, &t, 0, &[Some(0), Some(1), None, Some(0)]).await.unwrap();
    assert_eq!((q.score, q.total), (2, 4));
    a.tutorials.set_complete(u.id, &t, 0, true).await.unwrap();

    // Retry writes only the missing lessons and keeps the outline and the user's progress.
    let t2 = a.tutorials.build_now(u.id, st, false).await.unwrap();
    assert_eq!((t2.id, t2.status.as_str(), t2.ready_count()), (t.id, "ready", 4));
    assert_eq!(script.requests(), 9);
    let prog = a.tutorials.progress(u.id, t2.id).await.unwrap();
    assert!(prog[&0].done() && prog[&0].quiz_score == Some(2));
    assert_eq!(t2.percent(&prog), 25);
    assert_eq!(t2.resume_at(&prog), Some(1));

    // A ready tutorial is reused: no further provider calls, even for another learner.
    let other = demo::create(&a.profiles, &a.goals).await.unwrap();
    let p2 = a.roadmaps.build(other.id, "x").await.unwrap();
    let same: &skillpilot::roadmap::Step = p2.steps.iter().find(|s| s.skill_id == st.skill_id).unwrap();
    let t3: Tutorial = a.tutorials.build_now(other.id, same, false).await.unwrap();
    assert_eq!((t3.id, script.requests()), (t.id, 9));
    assert!(a.tutorials.progress(other.id, t3.id).await.unwrap().is_empty(), "progress is per user");
    db.drop_db().await;
}

#[tokio::test]
async fn no_provider_builds_a_labelled_reading_path() {
    let pages = page_server().await;
    let Some((a, db)) = app_with(Arc::new(llm::Disabled), &pages).await else {
        return;
    };
    let u = demo::create(&a.profiles, &a.goals).await.unwrap();
    let path = a.roadmaps.build(u.id, "x").await.unwrap();
    let st = &path.steps[0];
    let t = a.tutorials.build_now(u.id, st, false).await.unwrap();
    assert_eq!((t.status.as_str(), t.source.as_str()), ("ready", "curated"));
    assert!(t.notice.contains("No AI provider") && t.notice.contains("no AI"), "{}", t.notice);
    assert!(t.ready_count() >= 2);
    let l = a.tutorials.lesson(&t, 0).await.unwrap().body.unwrap();
    assert!(l.introduction.contains("without AI") && l.quiz.is_empty());
    assert!(matches!(a.tutorials.submit_quiz(u.id, &t, 0, &[]).await, Err(AppError::Conflict(_))));
    db.drop_db().await;
}

async fn send(r: &Router, req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, String) {
    let res = r.clone().oneshot(req).await.unwrap();
    let (p, b) = res.into_parts();
    (p.status, p.headers, String::from_utf8_lossy(&b.collect().await.unwrap().to_bytes()).into_owned())
}

fn get(path: &str, cookie: &str) -> Request<Body> {
    Request::get(path).header(header::COOKIE, cookie).body(Body::empty()).unwrap()
}

fn post(path: &str, cookie: &str, body: &str, htmx: bool) -> Request<Body> {
    let mut b = Request::post(path).header(header::COOKIE, cookie).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if htmx {
        b = b.header("hx-request", "true");
    }
    b.body(Body::from(body.to_string())).unwrap()
}

async fn demo_cookie(r: &Router) -> String {
    let (_, h, _) = send(r, post("/demo", "", "", false)).await;
    let c = h.get_all(header::SET_COOKIE).iter().map(|v| v.to_str().unwrap()).find(|v| v.starts_with("sp_sid=")).unwrap();
    c.split(';').next().unwrap().to_string()
}

#[tokio::test]
async fn tutorial_journey_over_http() {
    let pages = page_server().await;
    let Some((a, db)) = app_with(Arc::new(llm::Disabled), &pages).await else {
        return;
    };
    let r = web::router(a);
    let c = demo_cookie(&r).await;
    send(&r, post("/roadmap/build", &c, "", false)).await;
    let (_, _, body) = send(&r, get("/api/v1/roadmap", &c)).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let step = v["steps"][0]["step_id"].as_i64().unwrap();

    let (code, _, body) = send(&r, get(&format!("/library?step={step}"), &c)).await;
    assert_eq!(code, StatusCode::OK);
    assert!(body.contains("Build the tutorial"));

    let (code, _, body) = send(&r, post(&format!("/library/{step}/tutorial"), &c, "", true)).await;
    assert_eq!(code, StatusCode::OK);
    assert!(body.contains("id=\"tutorial\""));
    // The job runs in the background; poll the panel like the page does.
    let mut ready = false;
    for _ in 0..100 {
        let (_, _, body) = send(&r, get(&format!("/library/{step}/tutorial"), &c)).await;
        if body.contains("Start: ") {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(ready, "tutorial became readable");

    let (code, h, body) = send(&r, get(&format!("/library/{step}/lessons/1"), &c)).await;
    assert_eq!(code, StatusCode::OK);
    assert!(!body.contains(" style=") && !body.contains("<script>"), "no inline style or script");
    assert!(h["content-security-policy"].to_str().unwrap().contains("script-src 'self'"));
    assert!(body.contains("Reading path (no AI)") && body.contains("Mark lesson complete"));

    let (code, _, body) = send(&r, post(&format!("/library/{step}/lessons/1/complete"), &c, "done=true", true)).await;
    assert_eq!(code, StatusCode::OK);
    assert!(body.contains("Completed"));
    let (_, _, body) = send(&r, get(&format!("/library?step={step}"), &c)).await;
    assert!(body.contains("Continue: "), "resume link after reading");

    assert_eq!(send(&r, get(&format!("/library/{step}/lessons/99"), &c)).await.0, StatusCode::NOT_FOUND);
    assert_eq!(send(&r, get(&format!("/library/{step}/lessons/0"), &c)).await.0, StatusCode::NOT_FOUND);
    // Another user cannot reach this roadmap's step.
    let bob = demo_cookie(&r).await;
    assert_eq!(send(&r, get(&format!("/library/{step}/lessons/1"), &bob)).await.0, StatusCode::NOT_FOUND);
    assert_eq!(send(&r, post(&format!("/library/{step}/tutorial"), &bob, "", true)).await.0, StatusCode::NOT_FOUND);
    db.drop_db().await;
}
