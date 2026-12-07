//! Developer profiles ("Skill DNA") and self-reported skills. Every method is scoped by user ID.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool, Row, postgres::PgRow};

use crate::apperr::{AppError, AppResult, Validation, is_fk_violation};
use crate::skills::{Graph, Level};

pub const LEARNING_STYLES: [&str; 4] = ["hands-on", "reading", "video", "mixed"];
pub const THEME_SYSTEM: &str = "system";
pub const THEMES: [&str; 3] = ["light", "dark", "system"];

pub fn valid_theme(t: &str) -> bool {
    THEMES.contains(&t)
}

#[derive(Debug, Clone, Default)]
pub struct Profile {
    pub id: i64,
    pub display_name: String,
    pub job_title: String,
    pub experience_years: f64,
    pub career_goal: String,
    pub hours_per_week: i32,
    pub learning_style: String,
    pub is_demo: bool,
    /// Simulated LLM failure ("none" when off); see `llm::FailureMode`.
    pub failure_mode: String,
    pub theme: String,
    pub active_goal_id: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// The editable part of a profile.
#[derive(Debug, Clone, Default)]
pub struct Input {
    pub display_name: String,
    pub job_title: String,
    pub experience_years: f64,
    pub career_goal: String,
    pub hours_per_week: i32,
    pub learning_style: String,
}

impl Input {
    /// Normalises and checks the input.
    pub fn validate(&mut self) -> AppResult<()> {
        let mut v = Validation::new();
        self.display_name = self.display_name.trim().to_string();
        self.job_title = self.job_title.trim().to_string();
        self.career_goal = self.career_goal.trim().to_string();
        let n = self.display_name.chars().count();
        if !(1..=80).contains(&n) {
            v.add("display_name", "must be 1–80 characters");
        }
        if self.job_title.chars().count() > 120 {
            v.add("job_title", "must be at most 120 characters");
        }
        if self.career_goal.chars().count() > 500 {
            v.add("career_goal", "must be at most 500 characters");
        }
        if !(0.0..=60.0).contains(&self.experience_years) || self.experience_years.is_nan() {
            v.add("experience_years", "must be between 0 and 60");
        }
        if self.hours_per_week == 0 {
            self.hours_per_week = 6;
        }
        if !(1..=60).contains(&self.hours_per_week) {
            v.add("hours_per_week", "must be between 1 and 60");
        }
        if self.learning_style.is_empty() {
            self.learning_style = "hands-on".into();
        }
        if !LEARNING_STYLES.contains(&self.learning_style.as_str()) {
            v.add("learning_style", "unknown learning style");
        }
        v.into_result()
    }
}

#[derive(Debug, Clone)]
pub struct UserSkill {
    pub skill_id: i32,
    pub name: String,
    pub proficiency: Level,
    pub years: f64,
    /// "self" (entered by the user) or "milestone" (accepted after completing a step).
    pub source: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy)]
pub struct SkillInput {
    pub skill_id: i32,
    pub proficiency: Level,
    pub years: f64,
}

#[derive(Clone)]
pub struct Store {
    pool: PgPool,
    graph: Arc<Graph>,
}

const COLS: &str = "id, display_name, job_title, experience_years, career_goal, hours_per_week, learning_style, \
    is_demo, llm_failure_mode, theme, active_goal_id, created_at, updated_at";

fn scan(r: &PgRow) -> Profile {
    Profile {
        id: r.get(0),
        display_name: r.get(1),
        job_title: r.get(2),
        experience_years: r.get(3),
        career_goal: r.get(4),
        hours_per_week: r.get(5),
        learning_style: r.get(6),
        is_demo: r.get(7),
        failure_mode: r.get(8),
        theme: r.get(9),
        active_goal_id: r.get(10),
        created_at: r.get(11),
        updated_at: r.get(12),
    }
}

const UPSERT_SELF: &str = "INSERT INTO user_skills (user_id, skill_id, proficiency, years, source)
    VALUES ($1, $2, $3, $4, 'self')
    ON CONFLICT (user_id, skill_id) DO UPDATE
    SET proficiency = EXCLUDED.proficiency, years = EXCLUDED.years, source = 'self', updated_at = now()";

impl Store {
    pub fn new(pool: PgPool, graph: Arc<Graph>) -> Self {
        Self { pool, graph }
    }

    pub async fn create(&self, mut input: Input, demo: bool) -> AppResult<Profile> {
        input.validate()?;
        let r = sqlx::query(&format!(
            "INSERT INTO users (display_name, job_title, experience_years, career_goal, hours_per_week, learning_style, is_demo)
             VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING {COLS}"
        ))
        .bind(&input.display_name)
        .bind(&input.job_title)
        .bind(input.experience_years)
        .bind(&input.career_goal)
        .bind(input.hours_per_week)
        .bind(&input.learning_style)
        .bind(demo)
        .fetch_one(&self.pool)
        .await?;
        Ok(scan(&r))
    }

    pub async fn get(&self, user_id: i64) -> AppResult<Profile> {
        let r = sqlx::query(&format!("SELECT {COLS} FROM users WHERE id = $1"))
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await?;
        r.map(|r| scan(&r)).ok_or(AppError::NotFound)
    }

    pub async fn update(&self, user_id: i64, mut input: Input) -> AppResult<Profile> {
        input.validate()?;
        let r = sqlx::query(&format!(
            "UPDATE users SET display_name = $2, job_title = $3, experience_years = $4, career_goal = $5,
             hours_per_week = $6, learning_style = $7, updated_at = now() WHERE id = $1 RETURNING {COLS}"
        ))
        .bind(user_id)
        .bind(&input.display_name)
        .bind(&input.job_title)
        .bind(input.experience_years)
        .bind(&input.career_goal)
        .bind(input.hours_per_week)
        .bind(&input.learning_style)
        .fetch_optional(&self.pool)
        .await?;
        r.map(|r| scan(&r)).ok_or(AppError::NotFound)
    }

    /// Skills, highest proficiency first.
    pub async fn skills(&self, user_id: i64) -> AppResult<Vec<UserSkill>> {
        let rows = sqlx::query(
            "SELECT us.skill_id, sk.name, us.proficiency, us.years, us.source, us.updated_at
             FROM user_skills us JOIN skills sk ON sk.id = us.skill_id
             WHERE us.user_id = $1 ORDER BY us.proficiency DESC, sk.name",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|r| UserSkill {
                skill_id: r.get(0),
                name: r.get(1),
                proficiency: Level(r.get(2)),
                years: r.get(3),
                source: r.get(4),
                updated_at: r.get(5),
            })
            .collect())
    }

    pub async fn levels(&self, user_id: i64) -> AppResult<HashMap<i32, Level>> {
        Ok(self
            .skills(user_id)
            .await?
            .into_iter()
            .map(|s| (s.skill_id, s.proficiency))
            .collect())
    }

    fn validate_skill(&self, s: &SkillInput) -> AppResult<()> {
        let mut v = Validation::new();
        if !self.graph.has(s.skill_id) {
            v.add("skill_id", "unknown skill");
        }
        if !s.proficiency.valid() {
            v.add("proficiency", "must be between 1 (Beginner) and 5 (Expert)");
        }
        if !(0.0..=60.0).contains(&s.years) {
            v.add("years", "must be between 0 and 60");
        }
        v.into_result()
    }

    pub async fn upsert_skill(&self, user_id: i64, s: SkillInput) -> AppResult<()> {
        self.validate_skill(&s)?;
        sqlx::query(UPSERT_SELF)
            .bind(user_id)
            .bind(s.skill_id)
            .bind(s.proficiency.0)
            .bind(s.years)
            .execute(&self.pool)
            .await
            .map_err(wrap_fk)?;
        Ok(())
    }

    /// Saves several skills in one transaction; nothing is written if any is invalid.
    pub async fn upsert_skills(&self, user_id: i64, list: &[SkillInput]) -> AppResult<()> {
        for s in list {
            self.validate_skill(s)?;
        }
        let mut tx = self.pool.begin().await?;
        for s in list {
            sqlx::query(UPSERT_SELF)
                .bind(user_id)
                .bind(s.skill_id)
                .bind(s.proficiency.0)
                .bind(s.years)
                .execute(&mut *tx)
                .await
                .map_err(wrap_fk)?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Raises a skill to at least `level` after the user accepts a completed milestone. Never lowers.
    pub async fn raise_from_milestone(
        conn: &mut PgConnection,
        user_id: i64,
        skill_id: i32,
        level: Level,
    ) -> AppResult<()> {
        if !level.valid() {
            return Err(AppError::invalid("proficiency", "invalid level"));
        }
        sqlx::query(
            "INSERT INTO user_skills (user_id, skill_id, proficiency, years, source)
             VALUES ($1, $2, $3, 0, 'milestone')
             ON CONFLICT (user_id, skill_id) DO UPDATE
             SET proficiency = GREATEST(user_skills.proficiency, EXCLUDED.proficiency),
                 source = CASE WHEN EXCLUDED.proficiency > user_skills.proficiency THEN 'milestone' ELSE user_skills.source END,
                 updated_at = now()",
        )
        .bind(user_id)
        .bind(skill_id)
        .bind(level.0)
        .execute(conn)
        .await?;
        Ok(())
    }

    pub async fn remove_skill(&self, user_id: i64, skill_id: i32) -> AppResult<()> {
        let r = sqlx::query("DELETE FROM user_skills WHERE user_id = $1 AND skill_id = $2")
            .bind(user_id)
            .bind(skill_id)
            .execute(&self.pool)
            .await?;
        if r.rows_affected() == 0 {
            return Err(AppError::NotFound);
        }
        Ok(())
    }

    /// Stores the simulated LLM failure ("none" turns it off). The caller validates `mode`.
    pub async fn set_failure_mode(&self, user_id: i64, mode: &str) -> AppResult<()> {
        let r = sqlx::query(
            "UPDATE users SET llm_failure_mode = $2, simulate_llm_failure = ($2 <> 'none'), updated_at = now() WHERE id = $1",
        )
        .bind(user_id)
        .bind(mode)
        .execute(&self.pool)
        .await?;
        if r.rows_affected() == 0 {
            return Err(AppError::NotFound);
        }
        Ok(())
    }

    pub async fn set_theme(&self, user_id: i64, theme: &str) -> AppResult<()> {
        if !valid_theme(theme) {
            return Err(AppError::invalid("theme", "choose light, dark or system"));
        }
        let r = sqlx::query("UPDATE users SET theme = $2, updated_at = now() WHERE id = $1")
            .bind(user_id)
            .bind(theme)
            .execute(&self.pool)
            .await?;
        if r.rows_affected() == 0 {
            return Err(AppError::NotFound);
        }
        Ok(())
    }

    /// Removes the profile and, through ON DELETE CASCADE, all of its data.
    pub async fn delete(&self, user_id: i64) -> AppResult<()> {
        sqlx::query("DELETE FROM users WHERE id = $1")
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

fn wrap_fk(e: sqlx::Error) -> AppError {
    if is_fk_violation(&e) {
        AppError::NotFound
    } else {
        e.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_validation_normalises_defaults() {
        let mut i = Input {
            display_name: "  Ada ".into(),
            ..Default::default()
        };
        i.validate().unwrap();
        assert_eq!(
            (
                i.display_name.as_str(),
                i.hours_per_week,
                i.learning_style.as_str()
            ),
            ("Ada", 6, "hands-on")
        );
        let mut bad = Input {
            display_name: "".into(),
            experience_years: 70.0,
            learning_style: "osmosis".into(),
            ..Default::default()
        };
        let AppError::Validation(v) = bad.validate().unwrap_err() else {
            panic!()
        };
        assert_eq!(v.0.len(), 3);
    }
}
