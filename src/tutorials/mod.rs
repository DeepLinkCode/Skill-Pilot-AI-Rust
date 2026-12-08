//! Full tutorials for the Learning Library: multi-chapter lessons researched from the curated
//! reference pages and written by the LLM, stored once per (skill, from level, target level) and
//! read with per-user progress.
//!
//! Guarantees that hold whatever the model returns:
//! - only URLs from `seeds/resources.json` are ever fetched or cited (`research`, `content`);
//! - every lesson is checked against its sources and rejected when it copies them (`copied_pct`);
//! - a lesson is `ready` only with a validated body; anything else stays `pending`/`failed` and
//!   is labelled, never shown as finished content;
//! - with no provider configured the deterministic outline and lessons are used and labelled.

pub mod content;
pub mod research;
pub mod service;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::library::Resource;
use crate::skills::Level;

pub use content::{Lesson, LessonPlan, Outline, Question, Section};
pub use research::{SourcePage, SourceStore};
pub use service::{LessonView, Tutorial, TutorialSummary, Tutorials};

/// Content version: bump to invalidate every stored tutorial after a format change.
pub const CONTENT_VERSION: u32 = 1;

/// Lessons per tutorial. Enough for fundamentals → advanced without an unbounded bill.
pub const MIN_LESSONS: usize = 4;
pub const MAX_LESSONS: usize = 12;

/// A lesson sharing more than this share of its sentences with a source page is rejected.
pub const MAX_COPIED_PCT: i32 = 12;

pub const STATUS_GENERATING: &str = "generating";
pub const STATUS_READY: &str = "ready";
pub const STATUS_PARTIAL: &str = "partial";
pub const STATUS_FAILED: &str = "failed";

pub const LESSON_PENDING: &str = "pending";
pub const LESSON_READY: &str = "ready";
pub const LESSON_FAILED: &str = "failed";

pub const SOURCE_LLM: &str = "llm";
pub const SOURCE_CURATED: &str = "curated";

/// What a tutorial is about. Two learners on the same milestone share one tutorial.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    pub skill_id: i32,
    pub skill_name: String,
    pub from_level: Level,
    pub target_level: Level,
    /// Learning objectives of the milestone this tutorial serves.
    pub objectives: Vec<String>,
    /// The milestone assignment the tutorial must prepare for.
    pub assignment_title: String,
    pub assignment_brief: String,
}

impl Subject {
    /// Stable identity of the content; independent of the roadmap row, so a replan keeps it.
    pub fn cache_key(&self) -> String {
        let s = format!("v{}|{}|{}|{}", CONTENT_VERSION, self.skill_id, self.from_level.0, self.target_level.0);
        hex::encode(Sha256::digest(s.as_bytes()))
    }

    pub fn span(&self) -> String {
        if self.from_level == Level::NONE {
            format!("from scratch to {}", self.target_level.name().to_lowercase())
        } else {
            format!("from {} to {}", self.from_level.name().to_lowercase(), self.target_level.name().to_lowercase())
        }
    }
}

/// One cited reference, kept with the tutorial so attribution survives catalog changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Citation {
    pub title: String,
    pub url: String,
    pub kind: String,
    /// Whether the page text was read while researching (false: listed for further reading only).
    #[serde(default)]
    pub read: bool,
}

impl Citation {
    pub fn of(r: &Resource, read: bool) -> Citation {
        Citation { title: r.title.clone(), url: r.url.clone(), kind: r.kind.clone(), read }
    }
}

/// Per-user reading state of one lesson.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LessonProgress {
    pub completed_at: Option<DateTime<Utc>>,
    pub quiz_score: Option<i32>,
    pub quiz_total: Option<i32>,
    pub visited_at: Option<DateTime<Utc>>,
}

impl LessonProgress {
    pub fn done(&self) -> bool {
        self.completed_at.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subject(from: Level, to: Level) -> Subject {
        Subject {
            skill_id: 52,
            skill_name: "Golang".into(),
            from_level: from,
            target_level: to,
            objectives: vec!["Write idiomatic Go".into()],
            assignment_title: "Word frequency CLI".into(),
            assignment_brief: "Count words".into(),
        }
    }

    #[test]
    fn cache_key_tracks_the_subject_not_the_step() {
        let a = subject(Level::BEGINNER, Level::ADVANCED);
        let mut b = a.clone();
        b.assignment_title = "Something else".into();
        b.objectives.clear();
        assert_eq!(a.cache_key(), b.cache_key(), "the same skill and levels share a tutorial");
        assert_ne!(a.cache_key(), subject(Level::NONE, Level::ADVANCED).cache_key());
        assert_ne!(a.cache_key(), subject(Level::BEGINNER, Level::EXPERT).cache_key());
        assert_eq!(a.cache_key().len(), 64);
    }

    #[test]
    fn span_reads_naturally() {
        assert_eq!(subject(Level::NONE, Level::INTERMEDIATE).span(), "from scratch to intermediate");
        assert_eq!(subject(Level::BASIC, Level::ADVANCED).span(), "from basic to advanced");
    }
}
