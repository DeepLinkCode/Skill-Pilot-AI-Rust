//! Tutorial storage, the background generation job and per-user reading progress.
//!
//! A tutorial is claimed by one job at a time (process-local set plus the row status). The job
//! reads the references, plans the outline, then writes lessons one by one, saving each as soon
//! as it validates, so the first lessons can be read while later ones are still being written.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row, types::Json};

use super::content::{self, Lesson, Outline};
use super::research::SourceStore;
use super::{
    Citation, LESSON_FAILED, LESSON_READY, LessonProgress, MAX_COPIED_PCT, SOURCE_CURATED, SOURCE_LLM, STATUS_FAILED, STATUS_GENERATING, STATUS_PARTIAL,
    STATUS_READY, Subject,
};
use crate::apperr::{AppError, AppResult};
use crate::assignments::ProviderFor;
use crate::library::Catalog;
use crate::llm::{self, DynProvider, Kind, LlmError, Message, Request, Role};
use crate::roadmap::Step;
use crate::skills::{Graph, Level};

/// Error kind stored for a lesson rejected by the copy check.
pub const KIND_COPIED: &str = "copied";
const COPY_REJECT: &str = "too much of the lesson repeats the references verbatim";

/// What a roadmap step needs a tutorial about.
pub fn subject(st: &Step) -> Subject {
    Subject {
        skill_id: st.skill_id,
        skill_name: st.skill_name.clone(),
        from_level: st.from_level,
        target_level: st.target_level,
        objectives: st.objectives.clone(),
        assignment_title: st.assignment.title.clone(),
        assignment_brief: st.assignment.brief.clone(),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LessonMeta {
    pub idx: usize,
    pub chapter: usize,
    pub title: String,
    pub summary: String,
    pub status: String,
    pub words: i32,
    pub copied_pct: i32,
    pub error_kind: String,
}

impl LessonMeta {
    pub fn ready(&self) -> bool {
        self.status == LESSON_READY
    }

    pub fn failed(&self) -> bool {
        self.status == LESSON_FAILED
    }

    /// Reading time at about 200 words a minute.
    pub fn minutes(&self) -> i32 {
        (self.words / 200).max(1)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Tutorial {
    pub id: i64,
    pub cache_key: String,
    pub skill_id: i32,
    pub from_level: Level,
    pub target_level: Level,
    pub status: String,
    pub stage: String,
    pub source: String,
    pub notice: String,
    pub outline: Option<Outline>,
    pub sources: Vec<Citation>,
    pub model: String,
    pub error_kind: String,
    pub lessons: Vec<LessonMeta>,
    /// A job for it is running in this process.
    pub running: bool,
    pub updated_at: Option<DateTime<Utc>>,
}

impl Tutorial {
    pub fn generating(&self) -> bool {
        self.status == STATUS_GENERATING
    }

    /// Marked generating, but its job is gone (the server restarted mid-job).
    pub fn stalled(&self) -> bool {
        self.generating() && !self.running
    }

    pub fn ready_count(&self) -> usize {
        self.lessons.iter().filter(|l| l.ready()).count()
    }

    pub fn failed_count(&self) -> usize {
        self.lessons.iter().filter(|l| l.failed()).count()
    }

    pub fn curated(&self) -> bool {
        self.source == SOURCE_CURATED
    }

    /// Done lessons as a share of all lessons (0–100).
    pub fn percent(&self, prog: &HashMap<usize, LessonProgress>) -> i32 {
        if self.lessons.is_empty() {
            return 0;
        }
        let done = self.lessons.iter().filter(|l| prog.get(&l.idx).is_some_and(LessonProgress::done)).count();
        (done * 100 / self.lessons.len()) as i32
    }

    /// Where to continue: the last lesson visited if unfinished, else the next unfinished ready
    /// lesson after it, else the first unfinished ready lesson.
    pub fn resume_at(&self, prog: &HashMap<usize, LessonProgress>) -> Option<usize> {
        let open = |i: usize| self.lessons.get(i).is_some_and(|m| m.ready()) && !prog.get(&i).is_some_and(LessonProgress::done);
        let last = prog.iter().filter(|(i, p)| p.visited_at.is_some() && self.lessons.get(**i).is_some()).max_by_key(|(_, p)| p.visited_at).map(|(i, _)| *i);
        if let Some(i) = last {
            if open(i) {
                return Some(i);
            }
            if let Some(j) = (i + 1..self.lessons.len()).find(|j| open(*j)) {
                return Some(j);
            }
        }
        (0..self.lessons.len()).find(|j| open(*j)).or_else(|| self.lessons.iter().find(|m| m.ready()).map(|m| m.idx))
    }
}

pub struct LessonView {
    pub meta: LessonMeta,
    /// Only ready lessons have a body.
    pub body: Option<Lesson>,
    pub model: String,
}

/// Tutorial state and the user's progress, for the Learning Library index.
#[derive(Debug, Clone, Default)]
pub struct TutorialSummary {
    pub status: String,
    pub source: String,
    pub total: i64,
    pub ready: i64,
    pub done: i64,
}

#[derive(Debug, Clone)]
pub struct QuizAnswer {
    pub chosen: Option<usize>,
    pub correct: usize,
    pub explanation: String,
}

#[derive(Debug, Clone)]
pub struct QuizResult {
    pub score: i32,
    pub total: i32,
    pub answers: Vec<QuizAnswer>,
}

/// Removes a tutorial from the running set however the job ends.
struct Guard {
    set: Arc<Mutex<HashSet<i64>>>,
    id: i64,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Ok(mut s) = self.set.lock() {
            s.remove(&self.id);
        }
    }
}

struct Job {
    id: i64,
    /// Discard the stored outline and lessons first (upgrading a no-AI reading path).
    reset: bool,
    _guard: Guard,
}

enum AskError {
    Llm(LlmError),
    Rejected(String),
}

impl AskError {
    fn kind(&self) -> String {
        match self {
            AskError::Llm(e) => e.kind.as_str().into(),
            AskError::Rejected(m) if m.starts_with(COPY_REJECT) => KIND_COPIED.into(),
            AskError::Rejected(_) => Kind::InvalidOutput.as_str().into(),
        }
    }

    fn llm_kind(&self) -> Kind {
        match self {
            AskError::Llm(e) => e.kind,
            AskError::Rejected(_) => Kind::InvalidOutput,
        }
    }
}

#[derive(Clone)]
pub struct Tutorials {
    pool: PgPool,
    catalog: Arc<Catalog>,
    graph: Arc<Graph>,
    sources: SourceStore,
    provider: ProviderFor,
    timeout: Duration,
    running: Arc<Mutex<HashSet<i64>>>,
}

const COLS: &str = "id, cache_key, skill_id, from_level, target_level, status, stage, source, notice, outline, sources, model, error_kind, updated_at";

impl Tutorials {
    pub fn new(pool: PgPool, catalog: Arc<Catalog>, graph: Arc<Graph>, sources: SourceStore, provider: ProviderFor, timeout: Duration) -> Self {
        Self { pool, catalog, graph, sources, provider, timeout, running: Arc::new(Mutex::new(HashSet::new())) }
    }

    /// Replaces the page fetcher (tests point it at a local server).
    pub fn with_sources(mut self, s: SourceStore) -> Self {
        self.sources = s;
        self
    }

    fn is_running(&self, id: i64) -> bool {
        self.running.lock().map(|s| s.contains(&id)).unwrap_or(false)
    }

    pub async fn find(&self, sub: &Subject) -> AppResult<Option<Tutorial>> {
        self.load("cache_key = $1", &sub.cache_key()).await
    }

    async fn by_id(&self, id: i64) -> AppResult<Tutorial> {
        self.load("id = $1::text::bigint", &id.to_string()).await?.ok_or(AppError::NotFound)
    }

    async fn load(&self, cond: &str, arg: &str) -> AppResult<Option<Tutorial>> {
        let Some(r) = sqlx::query(&format!("SELECT {COLS} FROM tutorials WHERE {cond}")).bind(arg).fetch_optional(&self.pool).await? else {
            return Ok(None);
        };
        let outline: Option<Json<Outline>> = r.get(9);
        let Json(sources): Json<Vec<Citation>> = r.get(10);
        let mut t = Tutorial {
            id: r.get(0),
            cache_key: r.get(1),
            skill_id: r.get(2),
            from_level: Level(r.get(3)),
            target_level: Level(r.get(4)),
            status: r.get(5),
            stage: r.get(6),
            source: r.get(7),
            notice: r.get(8),
            outline: outline.map(|j| j.0),
            sources,
            model: r.get(11),
            error_kind: r.get(12),
            updated_at: Some(r.get(13)),
            ..Default::default()
        };
        t.running = self.is_running(t.id);
        t.lessons = self.lessons(t.id).await?;
        Ok(Some(t))
    }

    async fn lessons(&self, id: i64) -> AppResult<Vec<LessonMeta>> {
        let rows =
            sqlx::query("SELECT idx, chapter, title, summary, status, words, copied_pct, error_kind FROM tutorial_lessons WHERE tutorial_id = $1 ORDER BY idx")
                .bind(id)
                .fetch_all(&self.pool)
                .await?;
        Ok(rows
            .iter()
            .map(|r| LessonMeta {
                idx: r.get::<i16, _>(0) as usize,
                chapter: r.get::<i16, _>(1) as usize,
                title: r.get(2),
                summary: r.get(3),
                status: r.get(4),
                words: r.get(5),
                copied_pct: r.get::<i16, _>(6) as i32,
                error_kind: r.get(7),
            })
            .collect())
    }

    /// Tutorial state and the user's completed lessons for each cache key that has a tutorial.
    pub async fn summaries(&self, user_id: i64, keys: &[String]) -> AppResult<HashMap<String, TutorialSummary>> {
        let rows = sqlx::query(
            "SELECT t.cache_key, t.status, t.source,
                    (SELECT count(*) FROM tutorial_lessons l WHERE l.tutorial_id = t.id),
                    (SELECT count(*) FROM tutorial_lessons l WHERE l.tutorial_id = t.id AND l.status = 'ready'),
                    (SELECT count(*) FROM tutorial_progress p WHERE p.user_id = $1 AND p.tutorial_id = t.id AND p.completed_at IS NOT NULL)
             FROM tutorials t WHERE t.cache_key = ANY($2)",
        )
        .bind(user_id)
        .bind(keys)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.iter().map(|r| (r.get(0), TutorialSummary { status: r.get(1), source: r.get(2), total: r.get(3), ready: r.get(4), done: r.get(5) })).collect())
    }

    /// Creates the tutorial for a step, or resumes or retries it, and runs the job in the
    /// background. Ready AI tutorials are reused as they are; `refresh` only replaces a no-AI
    /// reading path.
    pub async fn start(&self, user_id: i64, st: &Step, refresh: bool) -> AppResult<Tutorial> {
        let sub = subject(st);
        if let Some(job) = self.claim(user_id, &sub, refresh).await? {
            let me = self.clone();
            let s = sub.clone();
            tokio::spawn(async move { me.run(job, user_id, s).await });
        }
        self.find(&sub).await?.ok_or(AppError::NotFound)
    }

    /// Like `start`, but waits for the job (tests and the eval suite).
    pub async fn build_now(&self, user_id: i64, st: &Step, refresh: bool) -> AppResult<Tutorial> {
        let sub = subject(st);
        if let Some(job) = self.claim(user_id, &sub, refresh).await? {
            self.run(job, user_id, sub.clone()).await;
        }
        self.find(&sub).await?.ok_or(AppError::NotFound)
    }

    async fn claim(&self, user_id: i64, sub: &Subject, refresh: bool) -> AppResult<Option<Job>> {
        sqlx::query(
            "INSERT INTO tutorials (cache_key, skill_id, from_level, target_level, status, stage, created_by)
             VALUES ($1, $2, $3, $4, 'generating', 'Queued', $5) ON CONFLICT (cache_key) DO NOTHING",
        )
        .bind(sub.cache_key())
        .bind(sub.skill_id)
        .bind(sub.from_level.0)
        .bind(sub.target_level.0)
        .bind(user_id)
        .execute(&self.pool)
        .await?;
        let t = self.find(sub).await?.ok_or(AppError::NotFound)?;
        let reset = refresh && t.curated() && t.status == STATUS_READY;
        let wanted = match t.status.as_str() {
            STATUS_GENERATING | STATUS_FAILED | STATUS_PARTIAL => true,
            _ => reset,
        };
        if !wanted {
            return Ok(None);
        }
        {
            let mut set = self.running.lock().map_err(|_| anyhow::anyhow!("tutorial job lock poisoned"))?;
            if !set.insert(t.id) {
                return Ok(None);
            }
        }
        let guard = Guard { set: self.running.clone(), id: t.id };
        sqlx::query("UPDATE tutorials SET status = 'generating', stage = 'Queued', error_kind = '', updated_at = now() WHERE id = $1")
            .bind(t.id)
            .execute(&self.pool)
            .await?;
        Ok(Some(Job { id: t.id, reset, _guard: guard }))
    }

    async fn run(&self, job: Job, user_id: i64, sub: Subject) {
        if let Err(e) = self.run_inner(&job, user_id, &sub).await {
            tracing::error!(tutorial = job.id, err = %e, "tutorials: job failed");
            let _ = sqlx::query("UPDATE tutorials SET status = 'failed', stage = '', error_kind = 'internal', updated_at = now() WHERE id = $1")
                .bind(job.id)
                .execute(&self.pool)
                .await;
        }
    }

    async fn stage(&self, id: i64, stage: &str) -> AppResult<()> {
        sqlx::query("UPDATE tutorials SET stage = $2, updated_at = now() WHERE id = $1").bind(id).bind(stage).execute(&self.pool).await?;
        Ok(())
    }

    async fn run_inner(&self, job: &Job, user_id: i64, sub: &Subject) -> AppResult<()> {
        let id = job.id;
        if job.reset {
            let mut tx = self.pool.begin().await?;
            sqlx::query("DELETE FROM tutorial_progress WHERE tutorial_id = $1").bind(id).execute(&mut *tx).await?;
            sqlx::query("DELETE FROM tutorial_lessons WHERE tutorial_id = $1").bind(id).execute(&mut *tx).await?;
            sqlx::query("UPDATE tutorials SET outline = NULL, source = 'llm', notice = '', model = '' WHERE id = $1").bind(id).execute(&mut *tx).await?;
            tx.commit().await?;
        }
        let t = self.by_id(id).await?;
        let (res, _) = self.catalog.for_skill(&self.graph, sub.skill_id);
        self.stage(id, &format!("Reading {} reference pages", res.len().min(super::research::MAX_SOURCES))).await?;
        let pages = self.sources.pages(&res).await;
        let p = (self.provider)(user_id).await;

        let (outline, cites, source) = match t.outline.clone() {
            Some(o) => (o, t.sources.clone(), t.source.clone()),
            None => {
                let cites: Vec<Citation> = res.iter().map(|r| Citation::of(r, pages.iter().any(|pg| pg.url == r.url && pg.ok()))).collect();
                let planned = if p.disabled() {
                    Err(Kind::Disabled)
                } else {
                    self.stage(id, "Planning chapters and lessons").await?;
                    let input = content::outline_input(sub, &cites, &pages);
                    self.ask(&p, content::OUTLINE_PROMPT, input, 4000, |raw| content::parse_outline(raw, &cites)).await.map_err(|e| e.llm_kind())
                };
                let (outline, source, notice, model) = match planned {
                    Ok((o, m)) => (o, SOURCE_LLM, String::new(), m),
                    Err(kind) => {
                        tracing::warn!(tutorial = id, kind = kind.as_str(), "tutorials: outline fell back");
                        let notice = format!(
                            "{} This tutorial is a reading path SkillPilot assembled from its checked references (no AI).",
                            llm::user_message(Some(kind))
                        );
                        (content::fallback_outline(sub, &cites), SOURCE_CURATED, notice, String::new())
                    }
                };
                let mut tx = self.pool.begin().await?;
                sqlx::query("UPDATE tutorials SET outline = $2, sources = $3, source = $4, notice = $5, model = $6, updated_at = now() WHERE id = $1")
                    .bind(id)
                    .bind(Json(&outline))
                    .bind(Json(&cites))
                    .bind(source)
                    .bind(&notice)
                    .bind(&model)
                    .execute(&mut *tx)
                    .await?;
                for (i, l) in outline.lessons.iter().enumerate() {
                    sqlx::query(
                        "INSERT INTO tutorial_lessons (tutorial_id, idx, chapter, title, summary, status) VALUES ($1, $2, $3, $4, $5, 'pending')
                         ON CONFLICT (tutorial_id, idx) DO NOTHING",
                    )
                    .bind(id)
                    .bind(i as i16)
                    .bind(l.chapter as i16)
                    .bind(&l.title)
                    .bind(&l.summary)
                    .execute(&mut *tx)
                    .await?;
                }
                tx.commit().await?;
                (outline, cites, source.to_string())
            }
        };

        let lessons = self.lessons(id).await?;
        let n = lessons.len();
        let mut streak: Option<(u32, String)> = None;
        let mut last_kind = String::new();
        for m in lessons.iter().filter(|m| !m.ready() && m.idx < outline.lessons.len()) {
            if source == SOURCE_CURATED {
                let l = content::fallback_lesson(sub, &outline, m.idx, &cites, &pages);
                self.save_ready(id, m.idx, &l, 0, "").await?;
                continue;
            }
            // Two provider failures in a row: the provider is down, so stop calling it.
            if let Some((count, kind)) = &streak {
                if *count >= 2 {
                    self.save_failed(id, m.idx, kind).await?;
                    continue;
                }
            }
            self.stage(id, &format!("Writing lesson {} of {}: {}", m.idx + 1, n, m.title)).await?;
            let input = content::lesson_input(sub, &outline, m.idx, &cites, &pages);
            let parse = |raw: &str| -> Result<(Lesson, i32), String> {
                let l = content::parse_lesson(raw, &cites)?;
                let pct = content::copied_pct(&l, &pages);
                if pct > MAX_COPIED_PCT {
                    return Err(format!("{COPY_REJECT} ({pct}% of sentences); rewrite every sentence in your own words"));
                }
                Ok((l, pct))
            };
            match self.ask(&p, content::LESSON_PROMPT, input, 9000, parse).await {
                Ok(((l, pct), model)) => {
                    streak = None;
                    self.save_ready(id, m.idx, &l, pct, &model).await?;
                }
                Err(e) => {
                    let kind = e.kind();
                    tracing::warn!(tutorial = id, lesson = m.idx, kind = %kind, "tutorials: lesson failed");
                    if matches!(e, AskError::Llm(_)) {
                        let c = streak.as_ref().map(|s| s.0).unwrap_or(0) + 1;
                        streak = Some((c, kind.clone()));
                    } else {
                        streak = None;
                    }
                    self.save_failed(id, m.idx, &kind).await?;
                    last_kind = kind;
                }
            }
        }

        let all = self.lessons(id).await?;
        let ready = all.iter().filter(|l| l.ready()).count();
        let status = if ready == all.len() && !all.is_empty() {
            STATUS_READY
        } else if ready > 0 {
            STATUS_PARTIAL
        } else {
            STATUS_FAILED
        };
        if last_kind.is_empty() {
            last_kind = all.iter().find(|l| l.failed()).map(|l| l.error_kind.clone()).unwrap_or_default();
        }
        sqlx::query("UPDATE tutorials SET status = $2, stage = '', error_kind = $3, updated_at = now() WHERE id = $1")
            .bind(id)
            .bind(status)
            .bind(if status == STATUS_READY { "" } else { last_kind.as_str() })
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// One JSON request, retried once with the validation error when the reply is rejected.
    /// Provider errors are not retried here: the adapters and the chain already did.
    async fn ask<T>(
        &self,
        p: &DynProvider,
        system: &str,
        user: String,
        max_tokens: u32,
        parse: impl Fn(&str) -> Result<T, String>,
    ) -> Result<(T, String), AskError> {
        let mut rejected: Option<String> = None;
        for _ in 0..2 {
            let mut text = user.clone();
            if let Some(why) = &rejected {
                text.push_str(&format!("\n\nYour previous reply was rejected: {why}. Reply again with the complete JSON object."));
            }
            let req = Request {
                messages: vec![Message::new(Role::System, system), Message::new(Role::User, text)],
                json: true,
                temperature: 0.4,
                max_tokens,
                timeout: Some(self.timeout),
                ..Default::default()
            };
            let resp = match tokio::time::timeout(self.timeout * 3, p.generate(req)).await {
                Err(_) => return Err(AskError::Llm(LlmError::new(Kind::Timeout, "tutorial request timed out"))),
                Ok(Err(e)) => return Err(AskError::Llm(e)),
                Ok(Ok(r)) => r,
            };
            match parse(&resp.content) {
                Ok(v) => {
                    let m = if resp.model.is_empty() { p.name() } else { resp.model };
                    return Ok((v, m.trim_start_matches("openai-compatible/").to_string()));
                }
                Err(e) => rejected = Some(e),
            }
        }
        Err(AskError::Rejected(rejected.unwrap_or_default()))
    }

    async fn save_ready(&self, id: i64, idx: usize, l: &Lesson, pct: i32, model: &str) -> AppResult<()> {
        sqlx::query(
            "UPDATE tutorial_lessons SET status = 'ready', body = $3, model = $4, copied_pct = $5, words = $6, error_kind = '', updated_at = now()
             WHERE tutorial_id = $1 AND idx = $2",
        )
        .bind(id)
        .bind(idx as i16)
        .bind(Json(l))
        .bind(model)
        .bind(pct as i16)
        .bind(l.words() as i32)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn save_failed(&self, id: i64, idx: usize, kind: &str) -> AppResult<()> {
        sqlx::query("UPDATE tutorial_lessons SET status = 'failed', body = NULL, error_kind = $3, updated_at = now() WHERE tutorial_id = $1 AND idx = $2")
            .bind(id)
            .bind(idx as i16)
            .bind(kind)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// A lesson's metadata and, when ready, its body.
    pub async fn lesson(&self, t: &Tutorial, idx: usize) -> AppResult<LessonView> {
        let meta = t.lessons.get(idx).cloned().ok_or(AppError::NotFound)?;
        let r = sqlx::query("SELECT body, model FROM tutorial_lessons WHERE tutorial_id = $1 AND idx = $2")
            .bind(t.id)
            .bind(idx as i16)
            .fetch_one(&self.pool)
            .await?;
        let body: Option<Json<Lesson>> = r.get(0);
        Ok(LessonView { body: if meta.ready() { body.map(|j| j.0) } else { None }, meta, model: r.get(1) })
    }

    pub async fn progress(&self, user_id: i64, tutorial_id: i64) -> AppResult<HashMap<usize, LessonProgress>> {
        let rows = sqlx::query("SELECT idx, completed_at, quiz_score, quiz_total, visited_at FROM tutorial_progress WHERE user_id = $1 AND tutorial_id = $2")
            .bind(user_id)
            .bind(tutorial_id)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .iter()
            .map(|r| {
                let p = LessonProgress {
                    completed_at: r.get(1),
                    quiz_score: r.get::<Option<i16>, _>(2).map(i32::from),
                    quiz_total: r.get::<Option<i16>, _>(3).map(i32::from),
                    visited_at: Some(r.get(4)),
                };
                (r.get::<i16, _>(0) as usize, p)
            })
            .collect())
    }

    fn ready_lesson(t: &Tutorial, idx: usize) -> AppResult<()> {
        match t.lessons.get(idx) {
            Some(m) if m.ready() => Ok(()),
            Some(_) => Err(AppError::conflict("this lesson is not ready yet")),
            None => Err(AppError::NotFound),
        }
    }

    /// Remembers where the user is reading, for "continue where you left off".
    pub async fn visit(&self, user_id: i64, t: &Tutorial, idx: usize) -> AppResult<()> {
        Self::ready_lesson(t, idx)?;
        sqlx::query(
            "INSERT INTO tutorial_progress (user_id, tutorial_id, idx, visited_at) VALUES ($1, $2, $3, now())
             ON CONFLICT (user_id, tutorial_id, idx) DO UPDATE SET visited_at = now()",
        )
        .bind(user_id)
        .bind(t.id)
        .bind(idx as i16)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn set_complete(&self, user_id: i64, t: &Tutorial, idx: usize, done: bool) -> AppResult<()> {
        Self::ready_lesson(t, idx)?;
        sqlx::query(
            "INSERT INTO tutorial_progress (user_id, tutorial_id, idx, completed_at) VALUES ($1, $2, $3, CASE WHEN $4 THEN now() END)
             ON CONFLICT (user_id, tutorial_id, idx)
             DO UPDATE SET completed_at = CASE WHEN $4 THEN COALESCE(tutorial_progress.completed_at, now()) END, visited_at = now()",
        )
        .bind(user_id)
        .bind(t.id)
        .bind(idx as i16)
        .bind(done)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Grades a quiz on the server (answers never reach the page before submission) and keeps
    /// the latest score.
    pub async fn submit_quiz(&self, user_id: i64, t: &Tutorial, idx: usize, chosen: &[Option<usize>]) -> AppResult<QuizResult> {
        Self::ready_lesson(t, idx)?;
        let l = self.lesson(t, idx).await?.body.ok_or(AppError::NotFound)?;
        if l.quiz.is_empty() {
            return Err(AppError::conflict("this lesson has no quiz"));
        }
        let answers: Vec<QuizAnswer> = l
            .quiz
            .iter()
            .enumerate()
            .map(|(i, q)| QuizAnswer { chosen: chosen.get(i).copied().flatten(), correct: q.answer, explanation: q.explanation.clone() })
            .collect();
        let score = answers.iter().filter(|a| a.chosen == Some(a.correct)).count() as i32;
        let total = answers.len() as i32;
        sqlx::query(
            "INSERT INTO tutorial_progress (user_id, tutorial_id, idx, quiz_score, quiz_total) VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (user_id, tutorial_id, idx) DO UPDATE SET quiz_score = EXCLUDED.quiz_score, quiz_total = EXCLUDED.quiz_total, visited_at = now()",
        )
        .bind(user_id)
        .bind(t.id)
        .bind(idx as i16)
        .bind(score as i16)
        .bind(total as i16)
        .execute(&self.pool)
        .await?;
        Ok(QuizResult { score, total, answers })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(idx: usize, ready: bool) -> LessonMeta {
        LessonMeta { idx, status: if ready { LESSON_READY } else { "pending" }.into(), ..Default::default() }
    }

    fn at(secs: i64, done: bool) -> LessonProgress {
        let t = DateTime::from_timestamp(secs, 0);
        LessonProgress { visited_at: t, completed_at: if done { t } else { None }, ..Default::default() }
    }

    #[test]
    fn resume_continues_where_the_user_left_off() {
        let t = Tutorial { lessons: vec![meta(0, true), meta(1, true), meta(2, true), meta(3, false)], ..Default::default() };
        let mut p = HashMap::new();
        assert_eq!(t.resume_at(&p), Some(0));
        p.insert(0, at(10, true));
        p.insert(1, at(20, false));
        assert_eq!(t.resume_at(&p), Some(1), "last visited, unfinished");
        p.insert(1, at(30, true));
        assert_eq!(t.resume_at(&p), Some(2), "next unfinished after it");
        p.insert(2, at(40, true));
        assert_eq!(t.resume_at(&p), Some(0), "everything ready is done: start of the tutorial");
        assert_eq!(t.percent(&p), 75);
    }
}
