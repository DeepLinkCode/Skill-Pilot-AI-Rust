//! Portable roadmap documents (Markdown and iCalendar, pure functions) and read-only share links.

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use sqlx::PgPool;

use crate::apperr::{AppError, AppResult};
use crate::auth::new_token;
use crate::roadmap::{Path, Status};

/// Keeps user-influenced text on one line and stops it from opening links or HTML.
fn md(s: &str) -> String {
    s.replace('\r', "")
        .replace('\n', " ")
        .replace('\\', "\\\\")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('[', "\\[")
        .replace(']', "\\]")
}

/// The roadmap as a checklist with objectives, assignments and rubrics.
pub fn markdown(p: &Path, owner: &str, now: DateTime<Utc>) -> String {
    let st = p.stats();
    let mut b = format!("# Learning roadmap: {}\n\n_", md(&p.goal_title));
    if !owner.is_empty() {
        b.push_str(&format!("{} · ", md(owner)));
    }
    b.push_str(&format!(
        "version {} · {}% complete ({}/{} milestones) · {} h remaining · exported {} from SkillPilot AI_\n\n",
        p.version,
        st.percent,
        st.completed,
        st.total,
        st.hours_total - st.hours_done,
        now.format("%-d %b %Y")
    ));
    for s in &p.steps {
        let bx = if s.status.done() { "x" } else { " " };
        b.push_str(&format!("## {}. [{bx}] {}\n\n", s.position, md(&s.title)));
        b.push_str(&format!(
            "- **Skill:** {} ({} → {}) · ~{} h · status: {}\n",
            md(&s.skill_name),
            s.from_level,
            s.target_level,
            s.estimated_hours,
            s.status.as_str().replace('_', " ")
        ));
        if !s.description.is_empty() {
            b.push_str(&format!("- {}\n", md(&s.description)));
        }
        if !s.objectives.is_empty() {
            b.push_str("- **Objectives:**\n");
            for o in &s.objectives {
                b.push_str(&format!("  - {}\n", md(o)));
            }
        }
        let a = &s.assignment;
        if !a.title.is_empty() {
            b.push_str(&format!(
                "- **Assignment: {}.** {}\n",
                md(&a.title),
                md(&a.brief)
            ));
            if !a.deliverable.is_empty() {
                b.push_str(&format!("  - Deliverable: {}\n", md(&a.deliverable)));
            }
            for c in &a.rubric {
                b.push_str(&format!("  - [{} pts] {}\n", c.weight, md(&c.description)));
            }
        }
        b.push('\n');
    }
    b
}

/// Escapes an iCalendar TEXT value (RFC 5545 §3.3.11).
fn ics_text(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace(';', "\\;")
        .replace(',', "\\,")
        .replace("\r\n", "\\n")
        .replace('\n', "\\n")
        .replace('\r', "")
}

/// Folds content lines longer than 75 octets without splitting UTF-8 sequences (RFC 5545 §3.1).
fn fold(s: &str) -> String {
    if s.len() <= 75 {
        return s.into();
    }
    let (mut out, mut n, mut limit) = (String::new(), 0, 75);
    for c in s.chars() {
        let size = c.len_utf8();
        if n + size > limit {
            out.push_str("\r\n ");
            n = 0;
            limit = 74; // the leading space counts towards the 75 octets
        }
        out.push(c);
        n += size;
    }
    out
}

/// Every unfinished milestone as an all-day event, back to back from `start`, paced by
/// `hours_per_week` (at least 1).
pub fn ics(p: &Path, hours_per_week: i32, start: DateTime<Utc>, domain: &str) -> String {
    let hpw = hours_per_week.max(1) as i64;
    let mut day =
        NaiveDate::from_ymd_opt(start.year(), start.month(), start.day()).expect("valid date");
    let stamp = start.format("%Y%m%dT%H%M%SZ").to_string();
    let mut b = String::new();
    let mut line = |s: String| {
        b.push_str(&fold(&s));
        b.push_str("\r\n");
    };
    line("BEGIN:VCALENDAR".into());
    line("VERSION:2.0".into());
    line("PRODID:-//SkillPilot AI//Roadmap export//EN".into());
    line("CALSCALE:GREGORIAN".into());
    line(format!(
        "X-WR-CALNAME:{}",
        ics_text(&format!("SkillPilot: {}", p.goal_title))
    ));
    for s in p
        .steps
        .iter()
        .filter(|s| !matches!(s.status, Status::Completed | Status::Skipped))
    {
        let days = ((s.estimated_hours.max(1) as i64 * 7 + hpw - 1) / hpw).max(1);
        let end = day + chrono::Days::new(days as u64);
        let mut desc = format!(
            "{} → {}, about {} h.",
            s.from_level, s.target_level, s.estimated_hours
        );
        if !s.assignment.title.is_empty() {
            desc.push_str(&format!(
                " Assignment: {}. {}",
                s.assignment.title, s.assignment.brief
            ));
        }
        line("BEGIN:VEVENT".into());
        line(format!("UID:sp-path{}-step{}@{domain}", p.id, s.id));
        line(format!("DTSTAMP:{stamp}"));
        line(format!("DTSTART;VALUE=DATE:{}", day.format("%Y%m%d")));
        line(format!("DTEND;VALUE=DATE:{}", end.format("%Y%m%d")));
        line(format!(
            "SUMMARY:{}",
            ics_text(&format!("{}. {}", s.position, s.title))
        ));
        line(format!("DESCRIPTION:{}", ics_text(&desc)));
        line("TRANSP:TRANSPARENT".into());
        line("END:VEVENT".into());
        day = end;
    }
    line("END:VCALENDAR".into());
    b
}

/// Read-only share links. Only an HMAC of the random token is stored.
#[derive(Clone)]
pub struct Shares {
    pool: PgPool,
    key: Vec<u8>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Share {
    pub active: bool,
    pub show_name: bool,
}

impl Shares {
    pub fn new(pool: PgPool, key: Vec<u8>) -> Self {
        Self { pool, key }
    }

    fn hash(&self, token: &str) -> Vec<u8> {
        let mut m = <Hmac<Sha256> as Mac>::new_from_slice(&self.key).expect("any key length");
        m.update(format!("roadmap-share:{token}").as_bytes());
        m.finalize().into_bytes().to_vec()
    }

    /// Replaces the user's link and returns the new token; the previous link stops working.
    pub async fn create(&self, user_id: i64, show_name: bool) -> AppResult<String> {
        let token = new_token();
        sqlx::query(
            "INSERT INTO roadmap_shares (user_id, token_hash, show_name) VALUES ($1, $2, $3)
             ON CONFLICT (user_id) DO UPDATE SET token_hash = EXCLUDED.token_hash, show_name = EXCLUDED.show_name, created_at = now()",
        )
        .bind(user_id)
        .bind(self.hash(&token))
        .bind(show_name)
        .execute(&self.pool)
        .await?;
        Ok(token)
    }

    pub async fn get(&self, user_id: i64) -> AppResult<Share> {
        let r: Option<bool> =
            sqlx::query_scalar("SELECT show_name FROM roadmap_shares WHERE user_id = $1")
                .bind(user_id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(r.map(|show_name| Share {
            active: true,
            show_name,
        })
        .unwrap_or_default())
    }

    pub async fn revoke(&self, user_id: i64) -> AppResult<()> {
        sqlx::query("DELETE FROM roadmap_shares WHERE user_id = $1")
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The owner of `token`; unknown, malformed and revoked tokens are all `NotFound`.
    pub async fn resolve(&self, token: &str) -> AppResult<(i64, bool)> {
        if token.len() != 43 {
            return Err(AppError::NotFound);
        }
        sqlx::query_as("SELECT user_id, show_name FROM roadmap_shares WHERE token_hash = $1")
            .bind(self.hash(token))
            .fetch_optional(&self.pool)
            .await?
            .ok_or(AppError::NotFound)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_and_escape() {
        let long = "SUMMARY:".to_string() + &"é".repeat(60);
        let f = fold(&long);
        assert!(f.split("\r\n").all(|l| l.len() <= 75));
        assert_eq!(f.replace("\r\n ", ""), long);
        assert_eq!(ics_text("a,b;c\nd"), "a\\,b\\;c\\nd");
        assert_eq!(
            md("[x](javascript:)\n<b>"),
            "\\[x\\](javascript:) &lt;b&gt;"
        );
    }
}
