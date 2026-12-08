//! AI Mentor (HTML, SSE stream, JSON), approvals and the Learning Library.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::Path as UrlPath;
use axum::http::{HeaderValue, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use tokio_stream::StreamExt;
use tokio_stream::wrappers::UnboundedReceiverStream;

use super::{Req, form, ok_html, path_id};
use crate::agent::{Message, Reply};
use crate::apperr::{AppError, AppResult};
use crate::llm::trace::with_progress;
use crate::roadmap::Step;
use crate::tutorials::service::subject;
use crate::tutorials::{LessonProgress, Tutorial};
use crate::web::respond::status_for;
use crate::web::views::mentor as mviews;
use crate::web::views::tutorials as tviews;

macro_rules! tri {
    ($r:expr, $e:expr) => {
        match $e {
            Ok(v) => v,
            Err(err) => return $r.fail(err.into()),
        }
    };
}

pub async fn mentor_page(r: Req) -> Response {
    let c = tri!(r, r.chrome("AI Mentor", "mentor").await);
    let msgs = tri!(r, r.app().mentor.history(r.uid, 40).await);
    let path = r.app().roadmaps.active(r.uid).await.ok();
    let next = path.as_ref().and_then(|p| p.next());
    ok_html(mviews::mentor(&c, &msgs, next))
}

fn exchange(text: &str, reply: &Reply) -> maud::Markup {
    let user = Message { role: "user".into(), content: text.trim().into(), created_at: reply.created_at, ..Default::default() };
    mviews::chat_exchange(&user, &Message::from_reply(reply))
}

pub async fn send_mentor(r: Req, body: Bytes) -> Response {
    let text = form(&body).get("message").to_string();
    let reply = tri!(r, r.app().mentor.respond(r.uid, &text).await);
    if !r.htmx() {
        return crate::web::respond::back(&r.ctx.headers, "/mentor", "");
    }
    let mut res = ok_html(exchange(&text, &reply));
    res.headers_mut().insert("hx-trigger", HeaderValue::from_static(r#"{"chatSent":true}"#));
    res
}

/// One mentor turn streamed as Server-Sent Events: "progress" lines (model calls, retries,
/// model switches, tools, fallback), then "done" with the rendered exchange or "error".
pub async fn stream_mentor(r: Req, body: Bytes) -> Response {
    let text = form(&body).get("message").to_string();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Event>();
    let progress_tx = tx.clone();
    let app = r.st.app.clone();
    let uid = r.uid;
    let path = r.ctx.path.clone();
    tokio::spawn(async move {
        let sink = Arc::new(move |m: String| {
            let _ = progress_tx.send(Event::default().event("progress").data(serde_json::to_string(&m).unwrap_or_default()));
        });
        let res = with_progress(sink, app.mentor.respond(uid, &text)).await;
        let ev = match res {
            Ok(reply) => Event::default().event("done").data(serde_json::to_string(&exchange(&text, &reply).into_string()).unwrap_or_default()),
            Err(e) => Event::default().event("error").data(serde_json::to_string(&status_for(&e, &path).1).unwrap_or_default()),
        };
        let _ = tx.send(ev);
    });
    let stream = UnboundedReceiverStream::new(rx).map(Ok::<_, Infallible>);
    let mut res = Sse::new(stream).keep_alive(KeepAlive::default()).into_response();
    // Ask nginx not to buffer the stream.
    res.headers_mut().insert("x-accel-buffering", HeaderValue::from_static("no"));
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

pub async fn api_mentor(r: Req, body: Bytes) -> Response {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct In {
        message: String,
    }
    let input: In = match serde_json::from_slice(&body) {
        Ok(i) => i,
        Err(e) => return r.fail(AppError::invalid("body", format!("invalid JSON: {e}"))),
    };
    let reply = tri!(r, r.app().mentor.respond(r.uid, &input.message).await);
    axum::Json(serde_json::json!({
        "mode": reply.mode.as_str(), "provider": reply.provider, "model": reply.model, "content": reply.content,
        "notice": reply.notice, "tool_calls": reply.tools, "trace": reply.trace, "pending_actions": reply.actions,
    }))
    .into_response()
}

async fn decide(r: Req, id: String, approve: bool) -> Response {
    let id = tri!(r, path_id(&id));
    let a = tri!(r, r.app().mentor.decide(r.uid, id, approve).await);
    let msg = match a.status.as_str() {
        "approved" => format!("Approved: {}", a.summary),
        "failed" => format!("Could not apply the change: {}", a.error),
        _ => "Change rejected; nothing was modified".into(),
    };
    r.after("/mentor", &msg, ok_html(mviews::action_card(&a)))
}

pub async fn approve_action(r: Req, UrlPath(id): UrlPath<String>) -> Response {
    decide(r, id, true).await
}

pub async fn reject_action(r: Req, UrlPath(id): UrlPath<String>) -> Response {
    decide(r, id, false).await
}

pub async fn clear_mentor(r: Req) -> Response {
    tri!(r, r.app().mentor.clear(r.uid).await);
    r.after("/mentor", "Conversation cleared", ok_html(maud::html! {}))
}

// ---- Learning Library ----

pub async fn library_page(r: Req) -> Response {
    let a = r.app();
    let c = tri!(r, r.chrome("Learning Library", "library").await);
    let path = match a.roadmaps.active(r.uid).await {
        Ok(p) => Some(p),
        Err(AppError::NotFound) => None,
        Err(e) => return r.fail(e),
    };
    let mut items = Vec::new();
    let mut want: i64 = r.query("step").parse().unwrap_or(0);
    if let Some(p) = &path {
        if want == 0 {
            want = p.next().or(p.steps.first()).map(|s| s.id).unwrap_or(0);
        }
        let keys: Vec<String> = p.steps.iter().map(|s| subject(s).cache_key()).collect();
        let mut sums = tri!(r, a.tutorials.summaries(r.uid, &keys).await);
        for st in &p.steps {
            let (resources, from_category) = a.library.catalog().for_skill(&a.graph, st.skill_id);
            let tutorial = sums.remove(&subject(st).cache_key());
            items.push(mviews::LibraryItem { step: st.clone(), resources, from_category, tutorial });
        }
    }
    let selected = items.iter().position(|i| i.step.id == want);
    let (tutorial, progress) = match selected {
        Some(i) => tri!(r, tutorial_and_progress(&r, &items[i].step).await),
        None => (None, HashMap::new()),
    };
    let sel = mviews::LibrarySelection { tutorial: tutorial.as_ref(), progress: &progress, ai_on: ai_on(&c) };
    ok_html(mviews::library(&c, path.as_ref(), &items, selected, &sel))
}

fn ai_on(c: &crate::web::views::layout::Chrome) -> bool {
    c.ai.configured && !c.ai.simulated
}

async fn tutorial_and_progress(r: &Req, st: &Step) -> AppResult<(Option<Tutorial>, HashMap<usize, LessonProgress>)> {
    let t = r.app().tutorials.find(&subject(st)).await?;
    let prog = match &t {
        Some(t) => r.app().tutorials.progress(r.uid, t.id).await?,
        None => HashMap::new(),
    };
    Ok((t, prog))
}

/// The step of the user's active roadmap (foreign or unknown IDs are NotFound).
async fn active_step(r: &Req, id: &str) -> AppResult<Step> {
    let id = path_id(id)?;
    let p = r.app().roadmaps.active(r.uid).await?;
    p.step(id).cloned().ok_or(AppError::NotFound)
}

async fn panel_markup(r: &Req, st: &Step) -> AppResult<maud::Markup> {
    let (t, prog) = tutorial_and_progress(r, st).await?;
    let fm = r.app().profiles.get(r.uid).await?.failure_mode;
    let ai = r.ai_status(&fm).await;
    Ok(tviews::panel(st, t.as_ref(), &prog, ai.configured && !ai.simulated))
}

/// The tutorial card alone (HTMX polls it while lessons are written).
pub async fn tutorial_panel(r: Req, UrlPath(id): UrlPath<String>) -> Response {
    let st = tri!(r, active_step(&r, &id).await);
    ok_html(tri!(r, panel_markup(&r, &st).await))
}

/// Starts (or resumes, retries, or upgrades to AI) the tutorial for a milestone.
pub async fn start_tutorial(r: Req, UrlPath(id): UrlPath<String>, body: Bytes) -> Response {
    let st = tri!(r, active_step(&r, &id).await);
    let refresh = form(&body).get("refresh") == "true";
    tri!(r, r.app().tutorials.start(r.uid, &st, refresh).await);
    if !r.htmx() {
        return crate::web::respond::redirect(&r.ctx.headers, &format!("/library?step={}", st.id));
    }
    ok_html(tri!(r, panel_markup(&r, &st).await))
}

/// Lesson numbers in URLs are 1-based.
fn lesson_idx(t: &Tutorial, n: &str) -> AppResult<usize> {
    let n: usize = n.parse().ok().filter(|n| *n >= 1).ok_or(AppError::NotFound)?;
    (n <= t.lessons.len()).then_some(n - 1).ok_or(AppError::NotFound)
}

async fn lesson_target(r: &Req, id: &str, n: &str) -> AppResult<(Step, Tutorial, usize)> {
    let st = active_step(r, id).await?;
    let t = r.app().tutorials.find(&subject(&st)).await?.ok_or(AppError::NotFound)?;
    let idx = lesson_idx(&t, n)?;
    Ok((st, t, idx))
}

pub async fn lesson_page(r: Req, UrlPath((id, n)): UrlPath<(String, String)>) -> Response {
    let (st, t, idx) = tri!(r, lesson_target(&r, &id, &n).await);
    let a = r.app();
    let view = tri!(r, a.tutorials.lesson(&t, idx).await);
    if view.body.is_some() {
        tri!(r, a.tutorials.visit(r.uid, &t, idx).await);
    }
    let prog = tri!(r, a.tutorials.progress(r.uid, t.id).await);
    let c = tri!(r, r.chrome(&view.meta.title, "library").await);
    ok_html(tviews::reader(&c, &tviews::ReaderData { step: &st, tutorial: &t, idx, lesson: view.body.as_ref(), model: &view.model, progress: &prog }))
}

pub async fn complete_lesson(r: Req, UrlPath((id, n)): UrlPath<(String, String)>, body: Bytes) -> Response {
    let (st, t, idx) = tri!(r, lesson_target(&r, &id, &n).await);
    let done = form(&body).get("done") != "false";
    tri!(r, r.app().tutorials.set_complete(r.uid, &t, idx, done).await);
    let msg = if done { "Lesson completed" } else { "Lesson marked as not done" };
    r.after(&format!("/library/{}/lessons/{}", st.id, idx + 1), msg, ok_html(tviews::complete_form(&st, idx, done)))
}

pub async fn submit_quiz(r: Req, UrlPath((id, n)): UrlPath<(String, String)>, body: Bytes) -> Response {
    let (st, t, idx) = tri!(r, lesson_target(&r, &id, &n).await);
    let f = form(&body);
    let l = tri!(r, r.app().tutorials.lesson(&t, idx).await).body;
    let Some(l) = l else {
        return r.fail(AppError::conflict("this lesson is not ready yet"));
    };
    let chosen: Vec<Option<usize>> = (0..l.quiz.len()).map(|i| f.get(&format!("q{i}")).parse().ok()).collect();
    let res = tri!(r, r.app().tutorials.submit_quiz(r.uid, &t, idx, &chosen).await);
    if !r.htmx() {
        let msg = format!("Quiz: {} / {} correct", res.score, res.total);
        return crate::web::respond::back(&r.ctx.headers, &format!("/library/{}/lessons/{}", st.id, idx + 1), &msg);
    }
    let p = LessonProgress { quiz_score: Some(res.score), quiz_total: Some(res.total), ..Default::default() };
    ok_html(tviews::quiz(&st, idx, &l, &p, Some(&res)))
}

/// Writes the study guide for a milestone (LLM, or the labelled fallback).
pub async fn generate_guide(r: Req, UrlPath(id): UrlPath<String>, body: Bytes) -> Response {
    let id = tri!(r, path_id(&id));
    let refresh = form(&body).get("refresh") == "true";
    let g = tri!(r, r.app().library.generate(r.uid, id, &r.app().roadmaps, refresh).await);
    if !r.htmx() {
        return crate::web::respond::back(&r.ctx.headers, &format!("/library?step={id}"), "Study guide ready");
    }
    let p = tri!(r, r.app().roadmaps.active(r.uid).await);
    let Some(st) = p.step(id) else {
        return r.fail(AppError::NotFound);
    };
    ok_html(mviews::guide_panel(st, Some(&g)))
}
