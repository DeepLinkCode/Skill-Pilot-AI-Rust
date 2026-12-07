//! Pure planning: ordering gaps into drafts, replanning with carry-over, and the step state machine.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::content::{Content, Prefs, generate};
use crate::gaps::GapResult;
use crate::skills::{Graph, Level};

/// Progress state of a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    NotStarted,
    InProgress,
    Completed,
    Blocked,
    Skipped,
}

impl Status {
    pub const ALL: [Status; 5] = [
        Status::NotStarted,
        Status::InProgress,
        Status::Completed,
        Status::Blocked,
        Status::Skipped,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Status::NotStarted => "not_started",
            Status::InProgress => "in_progress",
            Status::Completed => "completed",
            Status::Blocked => "blocked",
            Status::Skipped => "skipped",
        }
    }

    pub fn parse(s: &str) -> Option<Status> {
        Self::ALL.into_iter().find(|x| x.as_str() == s)
    }

    pub fn label(self) -> &'static str {
        match self {
            Status::NotStarted => "Not started",
            Status::InProgress => "In progress",
            Status::Completed => "Completed",
            Status::Blocked => "Blocked",
            Status::Skipped => "Skipped",
        }
    }

    /// Whether the step no longer blocks dependants.
    pub fn done(self) -> bool {
        matches!(self, Status::Completed | Status::Skipped)
    }

    /// Statuses reachable from `self`, in display order.
    pub fn allowed(self) -> &'static [Status] {
        use Status::*;
        match self {
            NotStarted => &[InProgress, Completed, Blocked, Skipped],
            InProgress => &[Completed, Blocked, Skipped, NotStarted],
            Blocked => &[InProgress, NotStarted, Skipped],
            Skipped => &[NotStarted, InProgress],
            Completed => &[InProgress],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransitionError {
    #[error("transition not allowed: {0} → {1}")]
    NotAllowed(&'static str, &'static str),
    #[error("prerequisites not completed")]
    Prerequisites,
}

/// Validates moving a step between statuses. `prereqs_done` reports whether every in-path
/// prerequisite is completed or skipped.
pub fn check_transition(
    from: Status,
    to: Status,
    prereqs_done: bool,
) -> Result<(), TransitionError> {
    if !from.allowed().contains(&to) {
        return Err(TransitionError::NotAllowed(from.label(), to.label()));
    }
    if matches!(to, Status::InProgress | Status::Completed) && !prereqs_done {
        return Err(TransitionError::Prerequisites);
    }
    Ok(())
}

/// A planned step before persistence.
#[derive(Debug, Clone)]
pub struct Draft {
    pub skill_id: i32,
    pub from_level: Level,
    pub target_level: Level,
    pub implied: bool,
    pub required_by: Vec<i32>,
    /// In-path prerequisite skill IDs.
    pub prerequisites: Vec<i32>,
    pub content: Content,
    pub status: Status,
    pub carried_from: Option<i64>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
}

/// Orders the unmet gaps into drafts; gaps are already topologically sorted.
pub fn plan(g: &Graph, res: &GapResult, p: &Prefs) -> Vec<Draft> {
    let items = res.gaps();
    let in_path: HashSet<i32> = items.iter().map(|i| i.skill_id).collect();
    items
        .into_iter()
        .map(|it| Draft {
            skill_id: it.skill_id,
            from_level: it.current,
            target_level: it.target,
            implied: it.implied,
            required_by: it.required_by.clone(),
            prerequisites: g
                .prerequisite_closure(&[it.skill_id])
                .into_iter()
                .filter(|p| in_path.contains(p))
                .collect(),
            content: generate(g, it.skill_id, it.current, it.target, &it.required_by, p),
            status: Status::NotStarted,
            carried_from: None,
            started_at: None,
            completed_at: None,
        })
        .collect()
}

/// Minimum information about a previous-version step needed for replanning.
#[derive(Debug, Clone)]
pub struct PrevStep {
    pub id: i64,
    pub skill_id: i32,
    pub from_level: Level,
    pub target_level: Level,
    pub status: Status,
    pub content: Content,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
}

/// How a skill's step changed between versions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub skill_id: i32,
    pub name: String,
    pub note: String,
}

/// Explains a replan to the user; stored as JSONB.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    #[serde(default)]
    pub kept: Vec<Change>,
    #[serde(default)]
    pub added: Vec<Change>,
    #[serde(default)]
    pub dropped: Vec<Change>,
    /// Completed work from the previous version no longer in the plan; kept in history.
    #[serde(default)]
    pub preserved: Vec<Change>,
}

impl Summary {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.dropped.is_empty() && self.preserved.is_empty()
    }
}

/// Merges new drafts with the previous version's steps, matched by skill.
///
/// A completed step whose target already satisfies the new target is carried over as completed;
/// otherwise the new step starts at the previously reached level. In-progress, blocked and
/// skipped steps keep their status and content. Completed work that drops out is Preserved.
pub fn replan(
    g: &Graph,
    drafts: Vec<Draft>,
    prev: &[PrevStep],
    p: &Prefs,
) -> (Vec<Draft>, Summary) {
    let mut sum = Summary::default();
    let old: HashMap<i32, &PrevStep> = prev.iter().map(|s| (s.skill_id, s)).collect();
    let mut used = HashSet::new();
    let ch = |id: i32, note: String| Change {
        skill_id: id,
        name: g.name(id),
        note,
    };
    let mut out = Vec::with_capacity(drafts.len());
    for mut d in drafts {
        let Some(o) = old.get(&d.skill_id) else {
            sum.added
                .push(ch(d.skill_id, "new gap for this goal".into()));
            out.push(d);
            continue;
        };
        used.insert(d.skill_id);
        if o.status == Status::Completed && o.target_level >= d.target_level {
            d.status = Status::Completed;
            d.content = o.content.clone();
            d.from_level = o.from_level;
            d.target_level = o.target_level;
            d.started_at = o.started_at;
            d.completed_at = o.completed_at;
            sum.kept
                .push(ch(d.skill_id, "completed step carried over".into()));
        } else if o.status == Status::Completed {
            let from = d.from_level.max(o.target_level);
            d.from_level = from;
            d.content = generate(g, d.skill_id, from, d.target_level, &d.required_by, p);
            sum.added.push(ch(
                d.skill_id,
                format!(
                    "target raised to {}; continues from {}",
                    d.target_level, from
                ),
            ));
        } else if o.target_level == d.target_level {
            d.status = o.status;
            d.content = o.content.clone();
            d.from_level = o.from_level;
            d.started_at = o.started_at;
            sum.kept.push(ch(
                d.skill_id,
                format!("kept with status {}", o.status.label()),
            ));
        } else {
            if o.status == Status::InProgress {
                d.status = Status::InProgress;
                d.started_at = o.started_at;
            }
            sum.kept.push(ch(
                d.skill_id,
                format!("target changed {} → {}", o.target_level, d.target_level),
            ));
        }
        d.carried_from = Some(o.id);
        out.push(d);
    }
    for o in prev {
        if used.contains(&o.skill_id) {
            continue;
        }
        if o.status == Status::Completed {
            sum.preserved.push(ch(
                o.skill_id,
                "completed earlier; no longer required, kept in history".into(),
            ));
        } else {
            sum.dropped
                .push(ch(o.skill_id, "not needed for the new goal".into()));
        }
    }
    for l in [
        &mut sum.kept,
        &mut sum.added,
        &mut sum.dropped,
        &mut sum.preserved,
    ] {
        l.sort_by(|a, b| a.name.cmp(&b.name));
    }
    (out, sum)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gaps::{Requirement, analyze};
    use crate::skills::{Skill, Source};
    use std::collections::BTreeMap;

    fn g() -> Graph {
        let s = |id, name: &str| Skill {
            id,
            name: name.into(),
            parent_id: None,
            source: Source::Official,
        };
        Graph::new(
            vec![s(1, "HTML"), s(2, "CSS"), s(3, "React"), s(4, "Go")],
            &BTreeMap::from([(3, vec![2]), (2, vec![1])]),
        )
        .unwrap()
    }

    fn prefs() -> Prefs {
        Prefs {
            learning_style: "hands-on".into(),
            hours_per_week: 6,
        }
    }

    #[test]
    fn plan_orders_prerequisites_first_with_in_path_prereqs() {
        let g = g();
        let r = analyze(
            &g,
            &HashMap::new(),
            &[Requirement {
                skill_id: 3,
                target: Level::INTERMEDIATE,
            }],
        );
        let d = plan(&g, &r, &prefs());
        assert_eq!(d.iter().map(|d| d.skill_id).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(d[2].prerequisites, [1, 2]);
        assert!(d[0].implied && d[0].content.title.starts_with("Get started"));
    }

    #[test]
    fn replan_carries_completed_and_reports_changes() {
        let g = g();
        let p = prefs();
        let r = analyze(
            &g,
            &HashMap::new(),
            &[
                Requirement {
                    skill_id: 3,
                    target: Level::INTERMEDIATE,
                },
                Requirement {
                    skill_id: 4,
                    target: Level::BASIC,
                },
            ],
        );
        let drafts = plan(&g, &r, &p);
        let prev = vec![
            PrevStep {
                id: 10,
                skill_id: 1,
                from_level: Level::NONE,
                target_level: Level::BASIC,
                status: Status::Completed,
                content: Content::default(),
                started_at: None,
                completed_at: None,
            },
            PrevStep {
                id: 11,
                skill_id: 3,
                from_level: Level::NONE,
                target_level: Level::BASIC,
                status: Status::Completed,
                content: Content::default(),
                started_at: None,
                completed_at: None,
            },
            PrevStep {
                id: 12,
                skill_id: 2,
                from_level: Level::NONE,
                target_level: Level::BASIC,
                status: Status::InProgress,
                content: Content::default(),
                started_at: None,
                completed_at: None,
            },
            PrevStep {
                id: 13,
                skill_id: 99,
                from_level: Level::NONE,
                target_level: Level::BASIC,
                status: Status::Completed,
                content: Content::default(),
                started_at: None,
                completed_at: None,
            },
        ];
        let (out, sum) = replan(&g, drafts, &prev, &p);
        let by: HashMap<i32, &Draft> = out.iter().map(|d| (d.skill_id, d)).collect();
        assert_eq!(by[&1].status, Status::Completed);
        assert_eq!(by[&1].carried_from, Some(10));
        assert_eq!(by[&3].status, Status::NotStarted);
        assert_eq!(by[&3].from_level, Level::BASIC);
        assert_eq!(by[&2].status, Status::InProgress);
        assert_eq!(
            sum.added.iter().map(|c| c.skill_id).collect::<Vec<_>>(),
            [4, 3]
        );
        assert_eq!(sum.preserved.len(), 1);
        assert!(!sum.is_empty());
    }

    #[test]
    fn transition_table() {
        use Status::*;
        assert!(check_transition(NotStarted, InProgress, true).is_ok());
        assert_eq!(
            check_transition(NotStarted, InProgress, false),
            Err(TransitionError::Prerequisites)
        );
        assert!(check_transition(NotStarted, Skipped, false).is_ok());
        assert!(matches!(
            check_transition(Completed, Skipped, true),
            Err(TransitionError::NotAllowed(..))
        ));
        assert!(check_transition(Completed, InProgress, true).is_ok());
        assert_eq!(Status::parse("in_progress"), Some(InProgress));
        assert_eq!(Status::parse("done"), None);
    }
}
