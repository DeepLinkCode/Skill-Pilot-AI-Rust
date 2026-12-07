//! Learning goals and their skill requirements.
//!
//! Templates (user_id IS NULL) are read-only definitions seeded from seeds/goals.json. Selecting
//! a template copies it into a goal owned by the user, which they may edit freely.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::Deserialize;
use sqlx::{PgConnection, PgPool, Row};

use crate::apperr::{AppError, AppResult, Validation};
use crate::gaps::Requirement as GapRequirement;
use crate::skills::{Graph, Level};

pub const KINDS: [&str; 4] = ["role", "stack", "project", "transition"];

#[derive(Debug, Clone)]
pub struct Goal {
    pub id: i64,
    pub template_key: String,
    pub kind: String,
    pub title: String,
    pub description: String,
    pub requirements: Vec<Requirement>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct Requirement {
    pub skill_id: i32,
    pub name: String,
    pub target: Level,
}

impl Goal {
    pub fn gap_requirements(&self) -> Vec<GapRequirement> {
        self.requirements
            .iter()
            .map(|r| GapRequirement {
                skill_id: r.skill_id,
                target: r.target,
            })
            .collect()
    }
}

#[derive(Debug, Clone, Default)]
pub struct Input {
    pub kind: String,
    pub title: String,
    pub description: String,
}

impl Input {
    fn validate(&mut self) -> AppResult<()> {
        let mut v = Validation::new();
        self.title = self.title.trim().to_string();
        self.description = self.description.trim().to_string();
        if !(1..=120).contains(&self.title.chars().count()) {
            v.add("title", "must be 1–120 characters");
        }
        if self.description.chars().count() > 1000 {
            v.add("description", "must be at most 1000 characters");
        }
        if !KINDS.contains(&self.kind.as_str()) {
            v.add("kind", "must be one of role, stack, project, transition");
        }
        v.into_result()
    }
}

#[derive(Deserialize)]
struct TemplateFile {
    #[allow(dead_code)]
    about: String,
    templates: Vec<Template>,
}

#[derive(Deserialize)]
struct Template {
    key: String,
    kind: String,
    title: String,
    description: String,
    requirements: Vec<TemplateReq>,
}

#[derive(Deserialize)]
struct TemplateReq {
    skill: i32,
    level: i16,
}

#[derive(Clone)]
pub struct Store {
    pool: PgPool,
    graph: Arc<Graph>,
}

/// Which goals `list` selects; values are always bound, never interpolated.
enum Filter {
    Templates,
    User(i64),
    One(i64, i64),
}

impl Store {
    pub fn new(pool: PgPool, graph: Arc<Graph>) -> Self {
        Self { pool, graph }
    }

    /// Validates and upserts goal templates in one transaction.
    pub async fn seed_templates(&self, data: &str) -> anyhow::Result<()> {
        let f: TemplateFile = serde_json::from_str(data)
            .map_err(|e| anyhow::anyhow!("decode goal templates: {e}"))?;
        let mut seen = HashSet::new();
        for t in &f.templates {
            let mut i = Input {
                kind: t.kind.clone(),
                title: t.title.clone(),
                description: t.description.clone(),
            };
            i.validate()
                .map_err(|e| anyhow::anyhow!("template {:?}: {e}", t.key))?;
            if t.key.is_empty() || !seen.insert(t.key.clone()) {
                anyhow::bail!("template key {:?} is empty or duplicated", t.key);
            }
            for r in &t.requirements {
                if !self.graph.has(r.skill) || !Level(r.level).valid() {
                    anyhow::bail!(
                        "template {:?}: invalid requirement skill={} level={}",
                        t.key,
                        r.skill,
                        r.level
                    );
                }
            }
        }
        let mut tx = self.pool.begin().await?;
        for t in &f.templates {
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO goals (user_id, template_key, kind, title, description) VALUES (NULL, $1, $2, $3, $4)
                 ON CONFLICT (template_key) WHERE user_id IS NULL
                 DO UPDATE SET kind = EXCLUDED.kind, title = EXCLUDED.title, description = EXCLUDED.description, updated_at = now()
                 RETURNING id",
            )
            .bind(&t.key)
            .bind(&t.kind)
            .bind(&t.title)
            .bind(&t.description)
            .fetch_one(&mut *tx)
            .await?;
            sqlx::query("DELETE FROM goal_skills WHERE goal_id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            for r in &t.requirements {
                sqlx::query(
                    "INSERT INTO goal_skills (goal_id, skill_id, target_level) VALUES ($1, $2, $3)",
                )
                .bind(id)
                .bind(r.skill)
                .bind(r.level)
                .execute(&mut *tx)
                .await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn templates(&self) -> AppResult<Vec<Goal>> {
        let mut c = self.pool.acquire().await?;
        list(&mut c, Filter::Templates).await
    }

    pub async fn list(&self, user_id: i64) -> AppResult<Vec<Goal>> {
        let mut c = self.pool.acquire().await?;
        list(&mut c, Filter::User(user_id)).await
    }

    pub async fn get(&self, user_id: i64, goal_id: i64) -> AppResult<Goal> {
        let mut c = self.pool.acquire().await?;
        list(&mut c, Filter::One(user_id, goal_id))
            .await?
            .into_iter()
            .next()
            .ok_or(AppError::NotFound)
    }

    /// Copies a template into a goal owned by `user_id`, inside the caller's transaction.
    pub async fn adopt_template(
        conn: &mut PgConnection,
        user_id: i64,
        key: &str,
    ) -> AppResult<i64> {
        let tpl: i64 =
            sqlx::query_scalar("SELECT id FROM goals WHERE user_id IS NULL AND template_key = $1")
                .bind(key)
                .fetch_optional(&mut *conn)
                .await?
                .ok_or(AppError::NotFound)?;
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO goals (user_id, template_key, kind, title, description)
             SELECT $1, template_key, kind, title, description FROM goals WHERE id = $2 RETURNING id",
        )
        .bind(user_id)
        .bind(tpl)
        .fetch_one(&mut *conn)
        .await?;
        sqlx::query("INSERT INTO goal_skills (goal_id, skill_id, target_level) SELECT $1, skill_id, target_level FROM goal_skills WHERE goal_id = $2")
            .bind(id)
            .bind(tpl)
            .execute(&mut *conn)
            .await?;
        Ok(id)
    }

    fn validate_requirement(&self, skill_id: i32, target: Level) -> AppResult<()> {
        let mut v = Validation::new();
        if !self.graph.has(skill_id) {
            v.add("skill_id", "unknown skill");
        }
        if !target.valid() {
            v.add("target_level", "must be between 1 and 5");
        }
        v.into_result()
    }

    /// Inserts a custom goal with optional initial requirements, inside the caller's transaction.
    pub async fn create(
        &self,
        conn: &mut PgConnection,
        user_id: i64,
        mut input: Input,
        reqs: &[GapRequirement],
    ) -> AppResult<i64> {
        input.validate()?;
        for r in reqs {
            self.validate_requirement(r.skill_id, r.target)?;
        }
        let id: i64 = sqlx::query_scalar("INSERT INTO goals (user_id, kind, title, description) VALUES ($1, $2, $3, $4) RETURNING id")
            .bind(user_id)
            .bind(&input.kind)
            .bind(&input.title)
            .bind(&input.description)
            .fetch_one(&mut *conn)
            .await?;
        for r in reqs {
            sqlx::query(
                "INSERT INTO goal_skills (goal_id, skill_id, target_level) VALUES ($1, $2, $3)
                 ON CONFLICT (goal_id, skill_id) DO UPDATE SET target_level = EXCLUDED.target_level",
            )
            .bind(id)
            .bind(r.skill_id)
            .bind(r.target.0)
            .execute(&mut *conn)
            .await?;
        }
        Ok(id)
    }

    /// Adds or updates a requirement on a goal owned by `user_id`.
    pub async fn set_requirement(
        &self,
        user_id: i64,
        goal_id: i64,
        skill_id: i32,
        target: Level,
    ) -> AppResult<()> {
        self.validate_requirement(skill_id, target)?;
        let r = sqlx::query(
            "INSERT INTO goal_skills (goal_id, skill_id, target_level)
             SELECT id, $3, $4 FROM goals WHERE id = $2 AND user_id = $1
             ON CONFLICT (goal_id, skill_id) DO UPDATE SET target_level = EXCLUDED.target_level",
        )
        .bind(user_id)
        .bind(goal_id)
        .bind(skill_id)
        .bind(target.0)
        .execute(&self.pool)
        .await?;
        if r.rows_affected() == 0 {
            return Err(AppError::NotFound);
        }
        self.touch(goal_id).await
    }

    pub async fn remove_requirement(
        &self,
        user_id: i64,
        goal_id: i64,
        skill_id: i32,
    ) -> AppResult<()> {
        let r = sqlx::query(
            "DELETE FROM goal_skills gs USING goals g WHERE gs.goal_id = g.id AND g.id = $2 AND g.user_id = $1 AND gs.skill_id = $3",
        )
        .bind(user_id)
        .bind(goal_id)
        .bind(skill_id)
        .execute(&self.pool)
        .await?;
        if r.rows_affected() == 0 {
            return Err(AppError::NotFound);
        }
        self.touch(goal_id).await
    }

    async fn touch(&self, goal_id: i64) -> AppResult<()> {
        sqlx::query("UPDATE goals SET updated_at = now() WHERE id = $1")
            .bind(goal_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Points the profile at `goal_id`, which must be owned by `user_id`.
    pub async fn set_active(conn: &mut PgConnection, user_id: i64, goal_id: i64) -> AppResult<()> {
        let r = sqlx::query(
            "UPDATE users SET active_goal_id = $2, updated_at = now()
             WHERE id = $1 AND EXISTS (SELECT 1 FROM goals WHERE id = $2 AND user_id = $1)",
        )
        .bind(user_id)
        .bind(goal_id)
        .execute(conn)
        .await?;
        if r.rows_affected() == 0 {
            return Err(AppError::NotFound);
        }
        Ok(())
    }

    pub async fn switch(&self, user_id: i64, goal_id: i64) -> AppResult<()> {
        let mut c = self.pool.acquire().await?;
        Self::set_active(&mut c, user_id, goal_id).await
    }

    /// The active goal, or `NotFound` if none is selected.
    pub async fn active(&self, user_id: i64) -> AppResult<Goal> {
        let id: Option<Option<i64>> =
            sqlx::query_scalar("SELECT active_goal_id FROM users WHERE id = $1")
                .bind(user_id)
                .fetch_optional(&self.pool)
                .await?;
        match id.flatten() {
            Some(g) => self.get(user_id, g).await,
            None => Err(AppError::NotFound),
        }
    }

    /// Copies a template and makes it the active goal, atomically.
    pub async fn activate_template(&self, user_id: i64, key: &str) -> AppResult<i64> {
        let mut tx = self.pool.begin().await?;
        let id = Self::adopt_template(&mut tx, user_id, key).await?;
        Self::set_active(&mut tx, user_id, id).await?;
        tx.commit().await?;
        Ok(id)
    }

    /// Creates a custom goal and makes it active, atomically.
    pub async fn create_and_activate(
        &self,
        user_id: i64,
        input: Input,
        reqs: &[GapRequirement],
    ) -> AppResult<i64> {
        let mut tx = self.pool.begin().await?;
        let id = self.create(&mut tx, user_id, input, reqs).await?;
        Self::set_active(&mut tx, user_id, id).await?;
        tx.commit().await?;
        Ok(id)
    }
}

async fn list(conn: &mut PgConnection, f: Filter) -> AppResult<Vec<Goal>> {
    const SEL: &str = "SELECT id, COALESCE(template_key, ''), kind, title, description, created_at, updated_at FROM goals WHERE ";
    const ORD: &str = " ORDER BY created_at, id";
    let rows = match f {
        Filter::Templates => {
            sqlx::query(&format!("{SEL}user_id IS NULL{ORD}"))
                .fetch_all(&mut *conn)
                .await?
        }
        Filter::User(u) => {
            sqlx::query(&format!("{SEL}user_id = $1{ORD}"))
                .bind(u)
                .fetch_all(&mut *conn)
                .await?
        }
        Filter::One(u, g) => {
            sqlx::query(&format!("{SEL}user_id = $1 AND id = $2{ORD}"))
                .bind(u)
                .bind(g)
                .fetch_all(&mut *conn)
                .await?
        }
    };
    let mut goals: Vec<Goal> = rows
        .iter()
        .map(|r| Goal {
            id: r.get(0),
            template_key: r.get(1),
            kind: r.get(2),
            title: r.get(3),
            description: r.get(4),
            requirements: vec![],
            created_at: r.get(5),
            updated_at: r.get(6),
        })
        .collect();
    if goals.is_empty() {
        return Ok(goals);
    }
    let ids: Vec<i64> = goals.iter().map(|g| g.id).collect();
    let idx: HashMap<i64, usize> = ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let reqs = sqlx::query(
        "SELECT gs.goal_id, gs.skill_id, sk.name, gs.target_level FROM goal_skills gs JOIN skills sk ON sk.id = gs.skill_id
         WHERE gs.goal_id = ANY($1) ORDER BY gs.target_level DESC, sk.name",
    )
    .bind(&ids)
    .fetch_all(&mut *conn)
    .await?;
    for r in reqs {
        let gid: i64 = r.get(0);
        goals[idx[&gid]].requirements.push(Requirement {
            skill_id: r.get(1),
            name: r.get(2),
            target: Level(r.get(3)),
        });
    }
    Ok(goals)
}
