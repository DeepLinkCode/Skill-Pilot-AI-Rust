//! Versioned roadmap persistence, progress transitions and history.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Row, postgres::PgRow, types::Json};

use super::content::{Assignment, Content, Prefs};
use super::plan::{
    Change, PrevStep, Status, Summary, TransitionError, check_transition, plan, replan,
};
use crate::apperr::{AppError, AppResult};
use crate::gaps::{GapResult, analyze};
use crate::goals::{self, Goal};
use crate::profile;
use crate::skills::{Graph, Level};

#[derive(Debug, Clone)]
pub struct Path {
    pub id: i64,
    pub goal_id: Option<i64>,
    pub goal_title: String,
    pub version: i32,
    pub status: String,
    pub reason: String,
    pub inputs_hash: String,
    pub summary: Summary,
    pub created_at: DateTime<Utc>,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone)]
pub struct Step {
    pub id: i64,
    pub path_id: i64,
    pub position: i32,
    pub skill_id: i32,
    pub skill_name: String,
    pub title: String,
    pub description: String,
    pub objectives: Vec<String>,
    pub prerequisites: Vec<i32>,
    pub from_level: Level,
    pub target_level: Level,
    pub estimated_hours: i32,
    pub assignment: Assignment,
    pub completion_criteria: String,
    pub status: Status,
    pub implied: bool,
    pub carried_from: Option<i64>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

impl Step {
    pub fn content(&self) -> Content {
        Content {
            title: self.title.clone(),
            description: self.description.clone(),
            objectives: self.objectives.clone(),
            estimated_hours: self.estimated_hours,
            assignment: self.assignment.clone(),
            completion_criteria: self.completion_criteria.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub total: i32,
    pub completed: i32,
    pub in_progress: i32,
    pub blocked: i32,
    pub skipped: i32,
    pub not_started: i32,
    pub hours_total: i32,
    pub hours_done: i32,
    pub percent: i32,
}

impl Path {
    pub fn stats(&self) -> Stats {
        let mut s = Stats::default();
        for st in &self.steps {
            s.total += 1;
            s.hours_total += st.estimated_hours;
            match st.status {
                Status::Completed => {
                    s.completed += 1;
                    s.hours_done += st.estimated_hours;
                }
                Status::InProgress => s.in_progress += 1,
                Status::Blocked => s.blocked += 1,
                Status::Skipped => s.skipped += 1,
                Status::NotStarted => s.not_started += 1,
            }
        }
        if s.total > 0 {
            s.percent = (s.completed + s.skipped) * 100 / s.total;
        }
        s
    }

    pub fn step(&self, id: i64) -> Option<&Step> {
        self.steps.iter().find(|s| s.id == id)
    }

    /// In-path prerequisite steps that are not yet done.
    pub fn pending_prereqs(&self, st: &Step) -> Vec<&Step> {
        self.steps
            .iter()
            .filter(|o| st.prerequisites.contains(&o.skill_id) && !o.status.done())
            .collect()
    }

    pub fn prereqs_done(&self, st: &Step) -> bool {
        self.pending_prereqs(st).is_empty()
    }

    /// An in-progress step first, otherwise the first not-started step whose prerequisites are
    /// done. Blocked steps are never recommended.
    pub fn next(&self) -> Option<&Step> {
        self.steps
            .iter()
            .find(|s| s.status == Status::InProgress)
            .or_else(|| {
                self.steps
                    .iter()
                    .find(|s| s.status == Status::NotStarted && self.prereqs_done(s))
            })
    }
}

#[derive(Debug, Clone)]
pub struct Event {
    pub id: i64,
    pub step_id: i64,
    pub step_title: String,
    pub skill_name: String,
    pub from_status: Status,
    pub to_status: Status,
    pub origin: String,
    pub note: String,
    pub created_at: DateTime<Utc>,
}

pub struct Analysis {
    pub goal: Goal,
    pub levels: HashMap<i32, Level>,
    pub result: GapResult,
}

#[derive(Debug, Clone)]
pub struct TransitionInput {
    pub step_id: i64,
    pub to: Status,
    /// When set, must equal the current status (optimistic concurrency).
    pub expected: Option<Status>,
    /// manual, agent or assignment.
    pub origin: String,
    pub note: String,
}

#[derive(Debug, Clone)]
pub struct TransitionResult {
    pub step: Step,
    pub from: Status,
    pub changed: bool,
}

/// Fingerprint of the goal definition a roadmap was planned from.
pub fn inputs_hash(goal: &Goal) -> String {
    let mut reqs: Vec<_> = goal
        .requirements
        .iter()
        .map(|r| (r.skill_id, r.target.0))
        .collect();
    reqs.sort_unstable();
    let mut s = goal.id.to_string();
    for (id, t) in reqs {
        s.push_str(&format!("|{id}:{t}"));
    }
    hex::encode(&Sha256::digest(s.as_bytes())[..8])
}

#[derive(Clone)]
pub struct Service {
    pool: PgPool,
    graph: Arc<Graph>,
    profiles: profile::Store,
    goals: goals::Store,
}

const PATH_COLS: &str =
    "id, goal_id, goal_title, version, status, reason, inputs_hash, change_summary, created_at";
const STEP_COLS: &str = "st.id, st.path_id, st.position, st.skill_id, sk.name, st.title, st.description, st.objectives, \
    st.prerequisite_skills, st.from_level, st.target_level, st.estimated_hours, st.assignment, st.completion_criteria, \
    st.status, st.implied, st.carried_from, st.started_at, st.completed_at, st.updated_at";

fn scan_path(r: &PgRow) -> Path {
    let Json(summary): Json<Summary> = r.try_get(7).unwrap_or_default();
    Path {
        id: r.get(0),
        goal_id: r.get(1),
        goal_title: r.get(2),
        version: r.get(3),
        status: r.get(4),
        reason: r.get(5),
        inputs_hash: r.get(6),
        summary,
        created_at: r.get(8),
        steps: vec![],
    }
}

fn scan_step(r: &PgRow) -> AppResult<Step> {
    let Json(objectives): Json<Vec<String>> = r.try_get(7)?;
    let Json(assignment): Json<Assignment> = r.try_get(12)?;
    let status: String = r.get(14);
    Ok(Step {
        id: r.get(0),
        path_id: r.get(1),
        position: r.get(2),
        skill_id: r.get(3),
        skill_name: r.get(4),
        title: r.get(5),
        description: r.get(6),
        objectives,
        prerequisites: r.get(8),
        from_level: Level(r.get(9)),
        target_level: Level(r.get(10)),
        estimated_hours: r.get(11),
        assignment,
        completion_criteria: r.get(13),
        status: Status::parse(&status).ok_or_else(|| anyhow::anyhow!("bad status {status}"))?,
        implied: r.get(15),
        carried_from: r.get(16),
        started_at: r.get(17),
        completed_at: r.get(18),
        updated_at: r.get(19),
    })
}

async fn load_steps(conn: &mut PgConnection, path_id: i64) -> AppResult<Vec<Step>> {
    let rows = sqlx::query(&format!(
        "SELECT {STEP_COLS} FROM learning_steps st JOIN skills sk ON sk.id = st.skill_id WHERE st.path_id = $1 ORDER BY st.position"
    ))
    .bind(path_id)
    .fetch_all(conn)
    .await?;
    rows.iter().map(scan_step).collect()
}

async fn load_path(conn: &mut PgConnection, user_id: i64, path_id: i64) -> AppResult<Path> {
    let r = sqlx::query(&format!(
        "SELECT {PATH_COLS} FROM learning_paths WHERE id = $1 AND user_id = $2"
    ))
    .bind(path_id)
    .bind(user_id)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(AppError::NotFound)?;
    let mut p = scan_path(&r);
    p.steps = load_steps(conn, path_id).await?;
    Ok(p)
}

impl Service {
    pub fn new(
        pool: PgPool,
        graph: Arc<Graph>,
        profiles: profile::Store,
        goals: goals::Store,
    ) -> Self {
        Self {
            pool,
            graph,
            profiles,
            goals,
        }
    }

    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// Gap analysis for the active goal.
    pub async fn analyze(&self, user_id: i64) -> AppResult<Analysis> {
        let goal = self.goals.active(user_id).await?;
        let levels = self.profiles.levels(user_id).await?;
        let result = analyze(&self.graph, &levels, &goal.gap_requirements());
        Ok(Analysis {
            goal,
            levels,
            result,
        })
    }

    /// Whether the active path was planned for a different goal definition.
    pub async fn stale(&self, user_id: i64, p: &Path) -> AppResult<bool> {
        match self.goals.active(user_id).await {
            Ok(g) => Ok(inputs_hash(&g) != p.inputs_hash),
            Err(AppError::NotFound) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Plans a new version for the active goal and makes it active, carrying progress over.
    pub async fn build(&self, user_id: i64, reason: &str) -> AppResult<Path> {
        let prof = self.profiles.get(user_id).await?;
        let an = match self.analyze(user_id).await {
            Err(AppError::NotFound) => {
                return Err(AppError::invalid(
                    "goal",
                    "select a goal before generating a roadmap",
                ));
            }
            other => other?,
        };
        let prefs = Prefs {
            learning_style: prof.learning_style,
            hours_per_week: prof.hours_per_week,
        };
        let mut drafts = plan(&self.graph, &an.result, &prefs);

        let mut tx = self.pool.begin().await?;
        // Serialise concurrent rebuilds for the same user.
        sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        let prev: Option<(i64, i32)> = sqlx::query_as(
            "SELECT id, version FROM learning_paths WHERE user_id = $1 AND status = 'active'",
        )
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?;
        let mut sum = Summary::default();
        let mut version = 0;
        if let Some((prev_id, v)) = prev {
            version = v;
            let steps = load_steps(&mut tx, prev_id).await?;
            let ps: Vec<PrevStep> = steps
                .iter()
                .map(|p| PrevStep {
                    id: p.id,
                    skill_id: p.skill_id,
                    from_level: p.from_level,
                    target_level: p.target_level,
                    status: p.status,
                    content: p.content(),
                    started_at: p.started_at,
                    completed_at: p.completed_at,
                })
                .collect();
            (drafts, sum) = replan(&self.graph, drafts, &ps, &prefs);
            sqlx::query("UPDATE learning_paths SET status = 'superseded' WHERE id = $1")
                .bind(prev_id)
                .execute(&mut *tx)
                .await?;
        } else {
            sum.added = drafts
                .iter()
                .map(|d| Change {
                    skill_id: d.skill_id,
                    name: self.graph.name(d.skill_id),
                    note: "initial plan".into(),
                })
                .collect();
        }
        if version == 0 {
            version = sqlx::query_scalar(
                "SELECT COALESCE(MAX(version), 0) FROM learning_paths WHERE user_id = $1",
            )
            .bind(user_id)
            .fetch_one(&mut *tx)
            .await?;
        }
        let new_id: i64 = sqlx::query_scalar(
            "INSERT INTO learning_paths (user_id, goal_id, goal_title, version, status, reason, inputs_hash, change_summary)
             VALUES ($1, $2, $3, $4, 'active', $5, $6, $7) RETURNING id",
        )
        .bind(user_id)
        .bind(an.goal.id)
        .bind(&an.goal.title)
        .bind(version + 1)
        .bind(reason)
        .bind(inputs_hash(&an.goal))
        .bind(Json(&sum))
        .fetch_one(&mut *tx)
        .await?;
        for (i, d) in drafts.iter().enumerate() {
            sqlx::query(
                "INSERT INTO learning_steps (path_id, position, skill_id, title, description, objectives, prerequisite_skills,
                 from_level, target_level, estimated_hours, assignment, completion_criteria, status, implied, carried_from,
                 started_at, completed_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17)",
            )
            .bind(new_id)
            .bind(i as i32 + 1)
            .bind(d.skill_id)
            .bind(&d.content.title)
            .bind(&d.content.description)
            .bind(Json(&d.content.objectives))
            .bind(&d.prerequisites)
            .bind(d.from_level.0)
            .bind(d.target_level.0)
            .bind(d.content.estimated_hours)
            .bind(Json(&d.content.assignment))
            .bind(&d.content.completion_criteria)
            .bind(d.status.as_str())
            .bind(d.implied)
            .bind(d.carried_from)
            .bind(d.started_at)
            .bind(d.completed_at)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        let mut c = self.pool.acquire().await?;
        load_path(&mut c, user_id, new_id).await
    }

    pub async fn active(&self, user_id: i64) -> AppResult<Path> {
        let id: i64 = sqlx::query_scalar(
            "SELECT id FROM learning_paths WHERE user_id = $1 AND status = 'active'",
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(AppError::NotFound)?;
        let mut c = self.pool.acquire().await?;
        load_path(&mut c, user_id, id).await
    }

    /// Every version, newest first, without steps.
    pub async fn history(&self, user_id: i64) -> AppResult<Vec<Path>> {
        let rows = sqlx::query(&format!(
            "SELECT {PATH_COLS} FROM learning_paths WHERE user_id = $1 ORDER BY version DESC"
        ))
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.iter().map(scan_path).collect())
    }

    /// Changes a step's status on the active roadmap. Repeating the current status is a no-op.
    pub async fn transition(
        &self,
        user_id: i64,
        mut input: TransitionInput,
    ) -> AppResult<TransitionResult> {
        if !matches!(input.origin.as_str(), "manual" | "agent" | "assignment") {
            return Err(AppError::invalid("origin", "unknown origin"));
        }
        if input.note.chars().count() > 500 {
            input.note = input.note.chars().take(500).collect();
        }
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(&format!(
            "SELECT {STEP_COLS} FROM learning_steps st JOIN skills sk ON sk.id = st.skill_id
             JOIN learning_paths lp ON lp.id = st.path_id
             WHERE st.id = $1 AND lp.user_id = $2 AND lp.status = 'active' FOR UPDATE OF st"
        ))
        .bind(input.step_id)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFound)?;
        let st = scan_step(&row)?;
        let from = st.status;
        if let Some(exp) = input.expected {
            if exp != st.status {
                return Err(AppError::conflict(format!(
                    "step is {}, expected {}",
                    st.status.label(),
                    exp.label()
                )));
            }
        }
        if st.status == input.to {
            return Ok(TransitionResult {
                step: st,
                from,
                changed: false,
            });
        }
        let pending: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM learning_steps WHERE path_id = $1 AND skill_id = ANY($2) AND status NOT IN ('completed', 'skipped')",
        )
        .bind(st.path_id)
        .bind(&st.prerequisites)
        .fetch_one(&mut *tx)
        .await?;
        check_transition(st.status, input.to, pending == 0).map_err(|e| match e {
            TransitionError::Prerequisites => AppError::conflict("prerequisites not completed"),
            other => AppError::conflict(other.to_string()),
        })?;
        sqlx::query(
            "UPDATE learning_steps SET status = $2, updated_at = now(),
             started_at = CASE WHEN $2 = 'in_progress' AND started_at IS NULL THEN now() ELSE started_at END,
             completed_at = CASE WHEN $2 = 'completed' THEN now() ELSE NULL END WHERE id = $1",
        )
        .bind(st.id)
        .bind(input.to.as_str())
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO progress_events (user_id, step_id, from_status, to_status, origin, note) VALUES ($1, $2, $3, $4, $5, $6)")
            .bind(user_id)
            .bind(st.id)
            .bind(st.status.as_str())
            .bind(input.to.as_str())
            .bind(&input.origin)
            .bind(&input.note)
            .execute(&mut *tx)
            .await?;
        let row = sqlx::query(&format!("SELECT {STEP_COLS} FROM learning_steps st JOIN skills sk ON sk.id = st.skill_id WHERE st.id = $1"))
            .bind(st.id)
            .fetch_one(&mut *tx)
            .await?;
        let step = scan_step(&row)?;
        tx.commit().await?;
        Ok(TransitionResult {
            step,
            from,
            changed: true,
        })
    }

    /// Moves a step one position up (-1) or down (+1); never before one of its prerequisites.
    pub async fn move_step(&self, user_id: i64, step_id: i64, delta: i32) -> AppResult<()> {
        if delta != -1 && delta != 1 {
            return Err(AppError::invalid("direction", "must be up or down"));
        }
        let mut tx = self.pool.begin().await?;
        let (path_id, pos): (i64, i32) = sqlx::query_as(
            "SELECT st.path_id, st.position FROM learning_steps st JOIN learning_paths lp ON lp.id = st.path_id
             WHERE st.id = $1 AND lp.user_id = $2 AND lp.status = 'active' FOR UPDATE OF st",
        )
        .bind(step_id)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFound)?;
        let steps = load_steps(&mut tx, path_id).await?;
        let i = (pos - 1) as i64;
        let j = i + delta as i64;
        if j < 0 || j >= steps.len() as i64 {
            return Err(AppError::conflict(format!(
                "step is already at the {}",
                if delta < 0 { "top" } else { "bottom" }
            )));
        }
        let (i, j) = (i as usize, j as usize);
        let (first, second) = (&steps[i.min(j)], &steps[i.max(j)]);
        if second.prerequisites.contains(&first.skill_id) {
            return Err(AppError::conflict(format!(
                "{} is a prerequisite of {}",
                first.skill_name, second.skill_name
            )));
        }
        sqlx::query(
            "UPDATE learning_steps SET position = CASE id WHEN $1 THEN $3::int WHEN $2 THEN $4::int END, updated_at = now() WHERE id IN ($1, $2)",
        )
        .bind(steps[i].id)
        .bind(steps[j].id)
        .bind(j as i32 + 1)
        .bind(i as i32 + 1)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Records a completed step's target level in the profile; the only path by which roadmap
    /// progress changes self-reported skills.
    pub async fn accept_level(&self, user_id: i64, step_id: i64) -> AppResult<Step> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(&format!(
            "SELECT {STEP_COLS} FROM learning_steps st JOIN skills sk ON sk.id = st.skill_id
             JOIN learning_paths lp ON lp.id = st.path_id WHERE st.id = $1 AND lp.user_id = $2"
        ))
        .bind(step_id)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFound)?;
        let st = scan_step(&row)?;
        if st.status != Status::Completed {
            return Err(AppError::conflict(
                "only completed steps can update your skill level",
            ));
        }
        profile::Store::raise_from_milestone(&mut tx, user_id, st.skill_id, st.target_level)
            .await?;
        tx.commit().await?;
        Ok(st)
    }

    pub async fn events(&self, user_id: i64, limit: i64) -> AppResult<Vec<Event>> {
        let rows = sqlx::query(
            "SELECT e.id, e.step_id, st.title, sk.name, e.from_status, e.to_status, e.origin, e.note, e.created_at
             FROM progress_events e JOIN learning_steps st ON st.id = e.step_id JOIN skills sk ON sk.id = st.skill_id
             WHERE e.user_id = $1 ORDER BY e.created_at DESC, e.id DESC LIMIT $2",
        )
        .bind(user_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|r| Event {
                id: r.get(0),
                step_id: r.get(1),
                step_title: r.get(2),
                skill_name: r.get(3),
                from_status: Status::parse(r.get::<&str, _>(4)).unwrap_or(Status::NotStarted),
                to_status: Status::parse(r.get::<&str, _>(5)).unwrap_or(Status::NotStarted),
                origin: r.get(6),
                note: r.get(7),
                created_at: r.get(8),
            })
            .collect())
    }
}
