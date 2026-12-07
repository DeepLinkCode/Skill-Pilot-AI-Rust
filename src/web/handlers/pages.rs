//! Overview, skills, goals, roadmap, progress, export, sharing and the read-only JSON API.

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::Path as UrlPath;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

use super::{Req, form, ok_html, path_id};
use crate::apperr::{AppError, AppResult};
use crate::export;
use crate::goals::Input as GoalInput;
use crate::profile::{Input, SkillInput};
use crate::roadmap::{Status, TransitionInput};
use crate::skillimport::MAX_INPUT;
use crate::skills::Level;
use crate::web::respond::{Form, html};
use crate::web::views::{pages, roadmap as rviews};

macro_rules! tri {
    ($r:expr, $e:expr) => {
        match $e {
            Ok(v) => v,
            Err(err) => return $r.fail(err.into()),
        }
    };
}

pub async fn overview(r: Req) -> Response {
    let a = r.app();
    let c = tri!(r, r.chrome("Overview", "overview").await);
    let skills = tri!(r, a.profiles.skills(r.uid).await);
    let (goal, gaps) = match a.roadmaps.analyze(r.uid).await {
        Ok(an) => (Some(an.goal), an.result),
        Err(AppError::NotFound) => (None, Default::default()),
        Err(e) => return r.fail(e),
    };
    let path = a.roadmaps.active(r.uid).await.ok();
    let stale = match &path {
        Some(p) => a.roadmaps.stale(r.uid, p).await.unwrap_or(false),
        None => false,
    };
    let d = pages::OverviewData {
        profile: c.user.clone(),
        skills,
        goal,
        gaps,
        path,
        stale,
        messages: a.mentor.history(r.uid, 4).await.unwrap_or_default(),
        events: a.roadmaps.events(r.uid, 5).await.unwrap_or_default(),
    };
    ok_html(pages::overview(&c, &d))
}

pub async fn skills_page(r: Req) -> Response {
    let c = tri!(r, r.chrome("My Skills", "skills").await);
    let list = tri!(r, r.app().profiles.skills(r.uid).await);
    ok_html(pages::skills_page(
        &c,
        &c.user,
        &list,
        &r.app().graph,
        &HashMap::new(),
    ))
}

/// A form's skill_id, or a skill_name matched exactly (case-insensitive) or uniquely by substring.
fn skill_by_name(r: &Req, f: &Form) -> AppResult<i32> {
    let g = &r.app().graph;
    let id = f.int("skill_id", 0)?;
    if id > 0 {
        return if g.has(id as i32) {
            Ok(id as i32)
        } else {
            Err(AppError::invalid("skill_id", "unknown skill"))
        };
    }
    let name = f.get("skill_name").trim();
    if let Some(s) = g.by_name(name) {
        return Ok(s.id);
    }
    match g.search(name, 2).as_slice() {
        [one] if !name.is_empty() => Ok(one.id),
        _ => Err(AppError::invalid("skill_id", "pick a skill from the list")),
    }
}

async fn after_skill_change(r: &Req, msg: &str) -> Response {
    if !r.htmx() {
        return crate::web::respond::back(&r.ctx.headers, "/skills", msg);
    }
    let list = tri!(r, r.app().profiles.skills(r.uid).await);
    r.after("/skills", msg, ok_html(pages::skill_table(&list)))
}

pub async fn save_skill(r: Req, body: Bytes) -> Response {
    let f = form(&body);
    let res: AppResult<i32> = async {
        let id = skill_by_name(&r, &f)?;
        let p = f.int("proficiency", 0)?;
        let years = f.float("years")?;
        r.app()
            .profiles
            .upsert_skill(
                r.uid,
                SkillInput {
                    skill_id: id,
                    proficiency: Level(p as i16),
                    years,
                },
            )
            .await?;
        Ok(id)
    }
    .await;
    let id = tri!(r, res);
    after_skill_change(&r, &format!("{} saved", r.app().graph.name(id))).await
}

pub async fn delete_skill(r: Req, UrlPath(id): UrlPath<String>) -> Response {
    let id = tri!(r, path_id(&id)) as i32;
    tri!(r, r.app().profiles.remove_skill(r.uid, id).await);
    after_skill_change(&r, &format!("{} removed", r.app().graph.name(id))).await
}

/// Detects skills in pasted text and renders a review table. Nothing is saved.
pub async fn import_preview(r: Req, body: Bytes) -> Response {
    let f = form(&body);
    let text = f.get("text");
    if text.trim().is_empty() {
        return r.fail(AppError::invalid(
            "text",
            "paste a CV, a profile summary, a go.mod or a package.json",
        ));
    }
    if text.len() > MAX_INPUT {
        return r.fail(AppError::invalid("text", "at most 20,000 characters"));
    }
    let d = r.app().importer.detect(text);
    let have = tri!(r, r.app().profiles.levels(r.uid).await);
    let rows: Vec<pages::ImportRow> = d
        .matches
        .into_iter()
        .map(|m| pages::ImportRow {
            current: have.get(&m.skill_id).copied().unwrap_or(Level::NONE),
            m,
        })
        .collect();
    ok_html(pages::import_review(d.kind.as_str(), &rows))
}

/// Saves the rows kept on the review screen, in one transaction.
pub async fn import_skills(r: Req, body: Bytes) -> Response {
    let f = form(&body);
    let mut list = Vec::new();
    for raw in f.all("skill_id") {
        let Ok(id) = raw.parse::<i32>() else {
            return r.fail(AppError::invalid("skill_id", "unknown skill"));
        };
        if f.get(&format!("keep_{raw}")) != "on" {
            continue;
        }
        let Ok(lv) = f.get(&format!("level_{raw}")).parse::<i16>() else {
            return r.fail(AppError::invalid("proficiency", "choose a level"));
        };
        let years = f.get(&format!("years_{raw}")).parse::<f64>().unwrap_or(0.0);
        list.push(SkillInput {
            skill_id: id,
            proficiency: Level(lv),
            years,
        });
    }
    if list.is_empty() {
        return r.fail(AppError::invalid(
            "skill_id",
            "select at least one skill to import",
        ));
    }
    if list.len() > 60 {
        return r.fail(AppError::invalid(
            "skill_id",
            "import at most 60 skills at once",
        ));
    }
    tri!(r, r.app().profiles.upsert_skills(r.uid, &list).await);
    after_skill_change(&r, &format!("Imported {} skills", list.len())).await
}

pub async fn save_profile(r: Req, body: Bytes) -> Response {
    let f = form(&body);
    let res: AppResult<()> = async {
        let input = Input {
            display_name: f.get("display_name").into(),
            job_title: f.get("job_title").into(),
            career_goal: f.get("career_goal").into(),
            learning_style: f.get("learning_style").into(),
            experience_years: f.float("experience_years")?,
            hours_per_week: f.int("hours_per_week", 0)? as i32,
        };
        r.app().profiles.update(r.uid, input).await.map(|_| ())
    }
    .await;
    match res {
        Err(AppError::Validation(v)) if r.htmx() => {
            let p = tri!(r, r.app().profiles.get(r.uid).await);
            html(
                StatusCode::UNPROCESSABLE_ENTITY,
                pages::profile_form(&p, &v.0.into_iter().collect()),
            )
        }
        Err(e) => r.fail(e),
        Ok(()) => {
            if !r.htmx() {
                return crate::web::respond::back(&r.ctx.headers, "/skills", "Profile saved");
            }
            let p = tri!(r, r.app().profiles.get(r.uid).await);
            r.after(
                "/skills",
                "Profile saved",
                ok_html(pages::profile_form(&p, &HashMap::new())),
            )
        }
    }
}

// ---- Skill Intelligence ----

async fn intel_markup(r: &Req) -> AppResult<maud::Markup> {
    let a = r.app();
    let c = r.chrome("Skill Intelligence", "intel").await?;
    let (goal, gaps) = match a.roadmaps.analyze(r.uid).await {
        Ok(an) => (Some(an.goal), an.result),
        Err(AppError::NotFound) => (None, Default::default()),
        Err(e) => return Err(e),
    };
    let path = a.roadmaps.active(r.uid).await.ok();
    let stale = match &path {
        Some(p) => a.roadmaps.stale(r.uid, p).await.unwrap_or(false),
        None => false,
    };
    let d = pages::IntelData {
        goal,
        goals: a.goals.list(r.uid).await?,
        templates: a.goals.templates().await?,
        gaps,
        graph: &a.graph,
        has_path: path.is_some(),
        stale,
    };
    Ok(pages::intel(&c, &d))
}

pub async fn intel_page(r: Req) -> Response {
    ok_html(tri!(r, intel_markup(&r).await))
}

/// Re-renders the page so gaps recalculate immediately.
async fn after_intel(r: &Req, msg: &str) -> Response {
    if !r.htmx() {
        return crate::web::respond::back(&r.ctx.headers, "/intel", msg);
    }
    r.after("/intel", msg, ok_html(tri!(r, intel_markup(r).await)))
}

pub async fn activate_template(r: Req, body: Bytes) -> Response {
    let key = form(&body).get("template").trim().to_string();
    tri!(r, r.app().goals.activate_template(r.uid, &key).await);
    after_intel(&r, "Goal changed — gaps recalculated").await
}

pub async fn switch_goal(r: Req, body: Bytes) -> Response {
    let id = tri!(r, form(&body).int("goal_id", 0));
    tri!(r, r.app().goals.switch(r.uid, id).await);
    after_intel(&r, "Goal switched — gaps recalculated").await
}

pub async fn create_goal(r: Req, body: Bytes) -> Response {
    let f = form(&body);
    let input = GoalInput {
        kind: f.get("kind").into(),
        title: f.get("title").into(),
        description: f.get("description").into(),
    };
    tri!(
        r,
        r.app().goals.create_and_activate(r.uid, input, &[]).await
    );
    after_intel(&r, "Custom goal created — add required skills").await
}

pub async fn set_requirement(r: Req, UrlPath(goal): UrlPath<String>, body: Bytes) -> Response {
    let f = form(&body);
    let res: AppResult<i32> = async {
        let goal = path_id(&goal)?;
        let skill = skill_by_name(&r, &f)?;
        let target = f.int("target_level", 0)?;
        r.app()
            .goals
            .set_requirement(r.uid, goal, skill, Level(target as i16))
            .await?;
        Ok(skill)
    }
    .await;
    let skill = tri!(r, res);
    after_intel(
        &r,
        &format!(
            "{} requirement saved — gaps recalculated",
            r.app().graph.name(skill)
        ),
    )
    .await
}

pub async fn delete_requirement(
    r: Req,
    UrlPath((goal, skill)): UrlPath<(String, String)>,
) -> Response {
    let goal = tri!(r, path_id(&goal));
    let skill = tri!(r, path_id(&skill)) as i32;
    tri!(
        r,
        r.app().goals.remove_requirement(r.uid, goal, skill).await
    );
    after_intel(
        &r,
        &format!(
            "{} requirement removed — gaps recalculated",
            r.app().graph.name(skill)
        ),
    )
    .await
}

// ---- Roadmap ----

async fn roadmap_markup(r: &Req) -> AppResult<maud::Markup> {
    let a = r.app();
    let c = r.chrome("Learning Roadmap", "roadmap").await?;
    let goal = match a.goals.active(r.uid).await {
        Ok(g) => Some(g),
        Err(AppError::NotFound) => None,
        Err(e) => return Err(e),
    };
    let path = match a.roadmaps.active(r.uid).await {
        Ok(p) => Some(p),
        Err(AppError::NotFound) => None,
        Err(e) => return Err(e),
    };
    let stale = match &path {
        Some(p) => a.roadmaps.stale(r.uid, p).await?,
        None => false,
    };
    let d = rviews::RoadmapData {
        path,
        goal,
        stale,
        graph: &a.graph,
        evals: a.assignments.latest_by_step(r.uid).await?,
        levels: a.profiles.levels(r.uid).await?,
        share: a.shares.get(r.uid).await?,
    };
    Ok(rviews::roadmap(&c, &d))
}

pub async fn roadmap_page(r: Req) -> Response {
    ok_html(tri!(r, roadmap_markup(&r).await))
}

async fn after_roadmap(r: &Req, msg: &str) -> Response {
    if !r.htmx() {
        return crate::web::respond::back(&r.ctx.headers, "/roadmap", msg);
    }
    let mut res = r.after("/roadmap", msg, ok_html(tri!(r, roadmap_markup(r).await)));
    // Builds may come from other pages; push the roadmap URL so the swap matches the address bar.
    let current = r
        .ctx
        .headers
        .get("hx-current-url")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !current.ends_with("/roadmap") {
        res.headers_mut()
            .insert("hx-push-url", HeaderValue::from_static("/roadmap"));
    }
    res
}

pub async fn build_roadmap(r: Req, body: Bytes) -> Response {
    let reason = form(&body).get("reason").trim().to_string();
    let reason = if reason.is_empty() {
        "generated from the UI".to_string()
    } else {
        super::truncate(&reason, 200)
    };
    let p = tri!(r, r.app().roadmaps.build(r.uid, &reason).await);
    let mut msg = format!("Roadmap v{} created", p.version);
    if p.version > 1 {
        msg.push_str(" — completed work carried over");
    }
    after_roadmap(&r, &msg).await
}

pub async fn step_status(r: Req, UrlPath(id): UrlPath<String>, body: Bytes) -> Response {
    let id = tri!(r, path_id(&id));
    let f = form(&body);
    let Some(to) = Status::parse(f.get("status")) else {
        return r.fail(AppError::invalid("status", "unknown status"));
    };
    let input = TransitionInput {
        step_id: id,
        to,
        expected: Status::parse(f.get("expected")),
        origin: if f.get("origin") == "assignment" {
            "assignment".into()
        } else {
            "manual".into()
        },
        note: String::new(),
    };
    let res = tri!(r, r.app().roadmaps.transition(r.uid, input).await);
    let mut msg = format!("{}: {}", res.step.title, res.step.status.label());
    if !res.changed {
        msg = format!("No change: already {}", res.step.status.label());
    } else if res.step.status == Status::Completed {
        if let Ok(p) = r.app().roadmaps.active(r.uid).await {
            msg.push_str(&match p.next() {
                Some(n) => format!(" · Next: {}", n.title),
                None => " · No more open milestones".into(),
            });
        }
    }
    after_roadmap(&r, &msg).await
}

pub async fn move_step(r: Req, UrlPath(id): UrlPath<String>, body: Bytes) -> Response {
    let id = tri!(r, path_id(&id));
    let delta = if form(&body).get("dir") == "up" {
        -1
    } else {
        1
    };
    tri!(r, r.app().roadmaps.move_step(r.uid, id, delta).await);
    after_roadmap(&r, "Step moved").await
}

pub async fn accept_level(r: Req, UrlPath(id): UrlPath<String>) -> Response {
    let id = tri!(r, path_id(&id));
    let st = tri!(r, r.app().roadmaps.accept_level(r.uid, id).await);
    after_roadmap(
        &r,
        &format!(
            "{} is now {} in your profile",
            st.skill_name, st.target_level
        ),
    )
    .await
}

pub async fn submit_assignment(r: Req, UrlPath(id): UrlPath<String>, body: Bytes) -> Response {
    let id = tri!(r, path_id(&id));
    let ev = tri!(
        r,
        r.app()
            .assignments
            .submit(r.uid, id, form(&body).get("content"))
            .await
    );
    let msg = format!("Evaluated: {}/100", ev.score);
    if !r.htmx() {
        return crate::web::respond::back(&r.ctx.headers, "/roadmap", &msg);
    }
    let p = tri!(r, r.app().roadmaps.active(r.uid).await);
    let Some(st) = p.step(id) else {
        return r.fail(AppError::NotFound);
    };
    r.after("/roadmap", &msg, ok_html(rviews::evaluation(&ev, st)))
}

pub async fn progress_page(r: Req) -> Response {
    let a = r.app();
    let c = tri!(r, r.chrome("Progress", "progress").await);
    let path = match a.roadmaps.active(r.uid).await {
        Ok(p) => Some(p),
        Err(AppError::NotFound) => None,
        Err(e) => return r.fail(e),
    };
    let events = a.roadmaps.events(r.uid, 30).await.unwrap_or_default();
    let mut steps: HashMap<i64, String> = events
        .iter()
        .map(|e| (e.step_id, e.step_title.clone()))
        .collect();
    if let Some(p) = &path {
        steps.extend(p.steps.iter().map(|s| (s.id, s.title.clone())));
    }
    let d = rviews::ProgressData {
        path,
        events,
        evals: a.assignments.history(r.uid, 30).await.unwrap_or_default(),
        history: a.roadmaps.history(r.uid).await.unwrap_or_default(),
        steps,
    };
    ok_html(rviews::progress(&c, &d))
}

// ---- Export and sharing ----

fn download(content_type: &'static str, name: String, body: String) -> Response {
    let mut r = body.into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    r
}

pub async fn export_markdown(r: Req) -> Response {
    let p = tri!(r, r.app().roadmaps.active(r.uid).await);
    let prof = tri!(r, r.app().profiles.get(r.uid).await);
    download(
        "text/markdown; charset=utf-8",
        format!("skillpilot-roadmap-v{}.md", p.version),
        export::markdown(&p, &prof.display_name, chrono::Utc::now()),
    )
}

pub async fn export_ics(r: Req) -> Response {
    let p = tri!(r, r.app().roadmaps.active(r.uid).await);
    let prof = tri!(r, r.app().profiles.get(r.uid).await);
    let host = r
        .app()
        .config
        .base_url
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .to_string();
    download(
        "text/calendar; charset=utf-8",
        format!("skillpilot-roadmap-v{}.ics", p.version),
        export::ics(&p, prof.hours_per_week, chrono::Utc::now(), &host),
    )
}

/// Issues a new read-only link (replacing any previous one) and shows it once.
pub async fn create_share(r: Req, body: Bytes) -> Response {
    tri!(r, r.app().roadmaps.active(r.uid).await);
    let token = tri!(
        r,
        r.app()
            .shares
            .create(r.uid, form(&body).get("show_name") == "on")
            .await
    );
    let link = format!("{}/share/{token}", r.app().config.base_url);
    if !r.htmx() {
        return crate::web::respond::back(
            &r.ctx.headers,
            "/roadmap",
            &format!("Share link created: {link}"),
        );
    }
    let sh = r.app().shares.get(r.uid).await.unwrap_or_default();
    r.after(
        "/roadmap",
        "Share link created; anyone with it can view your milestones",
        ok_html(rviews::share_card(sh, &link)),
    )
}

pub async fn revoke_share(r: Req) -> Response {
    tri!(r, r.app().shares.revoke(r.uid).await);
    r.after(
        "/roadmap",
        "Share link revoked",
        ok_html(rviews::share_card(Default::default(), "")),
    )
}

// ---- JSON API: a thin, read-mostly surface for scripts and tests ----

pub async fn api_profile(r: Req) -> Response {
    let p = tri!(r, r.app().profiles.get(r.uid).await);
    let skills = tri!(r, r.app().profiles.skills(r.uid).await);
    let skills: Vec<_> = skills
        .iter()
        .map(|s| serde_json::json!({"id": s.skill_id, "name": s.name, "proficiency": s.proficiency.0, "level": s.proficiency.to_string(), "years": s.years, "source": s.source}))
        .collect();
    axum::Json(serde_json::json!({"display_name": p.display_name, "job_title": p.job_title, "experience_years": p.experience_years, "career_goal": p.career_goal, "skills": skills}))
        .into_response()
}

async fn api_tool(r: Req, name: &str, args: &str) -> Response {
    match r
        .app()
        .mentor
        .tools()
        .execute(r.uid, name, &crate::llm::raw_json(args))
        .await
    {
        Ok(v) => axum::Json(v).into_response(),
        Err(crate::agent::ToolError::App(e)) => r.fail(e),
        Err(e) => r.fail(AppError::invalid("request", e.message())),
    }
}

pub async fn api_gaps(r: Req) -> Response {
    api_tool(r, "analyze_skill_gaps", "{}").await
}

pub async fn api_roadmap(r: Req) -> Response {
    api_tool(r, "get_progress", r#"{"include_steps":true}"#).await
}
