//! Typed tool registry. Arguments are decoded strictly (unknown fields rejected) and validated
//! before running; the user ID always comes from the session, never from arguments.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::apperr::{AppError, AppResult};
use crate::assignments::{Evaluation, Evaluator, MAX_SUBMISSION};
use crate::library::{Catalog, Resource};
use crate::llm::{ToolSpec, raw_json};
use crate::roadmap::{self, Path, Status, Step, Summary, TransitionInput};
use crate::skills::Graph;

#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("unknown tool: {0:?}")]
    Unknown(String),
    #[error("invalid tool arguments: {0}")]
    BadArguments(String),
    #[error(transparent)]
    App(#[from] AppError),
}

impl ToolError {
    /// Safe error text returned to the model and shown in the UI.
    pub fn message(&self) -> String {
        match self {
            ToolError::Unknown(_) | ToolError::BadArguments(_) => self.to_string(),
            ToolError::App(AppError::Validation(v)) => v.to_string(),
            ToolError::App(AppError::NotFound) => "not found (or not owned by this user)".into(),
            ToolError::App(AppError::Conflict(m)) => m.clone(),
            ToolError::App(_) => "internal error while executing the tool".into(),
        }
    }

    /// Expected failures that are not worth an error log.
    pub fn expected(&self) -> bool {
        !matches!(
            self,
            ToolError::App(AppError::Internal(_) | AppError::Timeout)
        )
    }
}

/// A model-requested change that waits for the user's approval.
#[derive(Debug, Clone, Default)]
pub struct Proposal {
    pub needed: bool,
    /// Shown next to Approve / Reject.
    pub summary: String,
}

type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
type RunFn = Arc<
    dyn for<'a> Fn(
            &'a Domain,
            i64,
            &'a RawValue,
        ) -> BoxFut<'a, Result<serde_json::Value, ToolError>>
        + Send
        + Sync,
>;
type ProposeFn = Arc<
    dyn for<'a> Fn(&'a Domain, i64, &'a RawValue) -> BoxFut<'a, Result<Proposal, ToolError>>
        + Send
        + Sync,
>;

pub struct Tool {
    pub spec: ToolSpec,
    /// Tools with side effects are never re-run by the fallback.
    pub mutates: bool,
    run: RunFn,
    propose: Option<ProposeFn>,
}

/// Tool inputs implement this; `validate` normalises and bounds every field.
pub trait Input: DeserializeOwned + Send + Sync + 'static {
    fn validate(&mut self) -> AppResult<()> {
        Ok(())
    }
}

pub fn decode<I: Input>(raw: &RawValue) -> Result<I, ToolError> {
    let s = raw.get().trim();
    let s = if s.is_empty() || s == "null" { "{}" } else { s };
    let mut v: I = serde_json::from_str(s).map_err(|e| ToolError::BadArguments(e.to_string()))?;
    v.validate()
        .map_err(|e| ToolError::BadArguments(e.to_string()))?;
    Ok(v)
}

fn tool<I, O, F>(name: &str, desc: &str, schema: &str, mutates: bool, f: F) -> Tool
where
    I: Input,
    O: Serialize + Send,
    F: for<'a> Fn(&'a Domain, i64, I) -> BoxFut<'a, AppResult<O>> + Send + Sync + 'static,
{
    let f = Arc::new(f);
    Tool {
        spec: ToolSpec {
            name: name.into(),
            description: desc.into(),
            parameters: raw_json(schema),
        },
        mutates,
        run: Arc::new(move |d, uid, raw| {
            let f = f.clone();
            Box::pin(async move {
                let input = decode::<I>(raw)?;
                let out = f(d, uid, input).await?;
                serde_json::to_value(out).map_err(|e| ToolError::App(AppError::Internal(e.into())))
            })
        }),
        propose: None,
    }
}

/// Makes `t` ask for approval whenever `f` says so. `f` sees the same validated input and
/// should check ownership, so a bad call fails at once instead of becoming a proposal.
fn confirm_when<I, F>(mut t: Tool, f: F) -> Tool
where
    I: Input,
    F: for<'a> Fn(&'a Domain, i64, I) -> BoxFut<'a, AppResult<Proposal>> + Send + Sync + 'static,
{
    let f = Arc::new(f);
    t.propose = Some(Arc::new(move |d, uid, raw| {
        let f = f.clone();
        Box::pin(async move {
            let input = decode::<I>(raw)?;
            Ok(f(d, uid, input).await?)
        })
    }));
    t
}

/// The services tools call: the same code the UI uses.
#[derive(Clone)]
pub struct Domain {
    pub roadmaps: roadmap::Service,
    pub assignments: Evaluator,
    pub library: Option<Arc<Catalog>>,
    pub graph: Arc<Graph>,
}

/// Allow-list of tools in registration order.
pub struct Registry {
    domain: Domain,
    tools: HashMap<String, Tool>,
    order: Vec<String>,
}

impl Registry {
    pub fn specs(&self) -> Vec<ToolSpec> {
        self.order
            .iter()
            .map(|n| self.tools[n].spec.clone())
            .collect()
    }

    pub fn get(&self, name: &str) -> Option<&Tool> {
        self.tools.get(name)
    }

    /// Runs a tool for `user_id` (from the session).
    pub async fn execute(
        &self,
        user_id: i64,
        name: &str,
        args: &RawValue,
    ) -> Result<serde_json::Value, ToolError> {
        let t = self
            .tools
            .get(name)
            .ok_or_else(|| ToolError::Unknown(name.into()))?;
        (t.run)(&self.domain, user_id, args).await
    }

    /// Whether running `name` with `args` needs the user's approval first.
    pub async fn propose(
        &self,
        user_id: i64,
        name: &str,
        args: &RawValue,
    ) -> Result<Proposal, ToolError> {
        let t = self
            .tools
            .get(name)
            .ok_or_else(|| ToolError::Unknown(name.into()))?;
        match &t.propose {
            Some(p) => p(&self.domain, user_id, args).await,
            None => Ok(Proposal::default()),
        }
    }
}

// ---- inputs and outputs ----

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct NoArgs {}
impl Input for NoArgs {}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct GeneratePathIn {
    #[serde(default)]
    pub reason: String,
}
impl Input for GeneratePathIn {
    fn validate(&mut self) -> AppResult<()> {
        self.reason = self.reason.trim().to_string();
        if self.reason.chars().count() > 200 {
            return Err(AppError::invalid("reason", "at most 200 characters"));
        }
        Ok(())
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct GetProgressIn {
    #[serde(default)]
    pub include_steps: bool,
}
impl Input for GetProgressIn {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateProgressIn {
    pub step_id: i64,
    pub status: String,
    #[serde(default)]
    pub note: String,
}
impl Input for UpdateProgressIn {
    fn validate(&mut self) -> AppResult<()> {
        let mut v = crate::apperr::Validation::new();
        if self.step_id <= 0 {
            v.add("step_id", "required");
        }
        if Status::parse(&self.status).is_none() {
            v.add(
                "status",
                "must be one of not_started, in_progress, completed, blocked, skipped",
            );
        }
        if self.note.chars().count() > 300 {
            v.add("note", "at most 300 characters");
        }
        v.into_result()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvaluateIn {
    pub step_id: i64,
    pub submission: String,
}
impl Input for EvaluateIn {
    fn validate(&mut self) -> AppResult<()> {
        let mut v = crate::apperr::Validation::new();
        if self.step_id <= 0 {
            v.add("step_id", "required");
        }
        if self.submission.trim().is_empty() {
            v.add("submission", "required");
        } else if self.submission.chars().count() > MAX_SUBMISSION {
            v.add("submission", "too long");
        }
        v.into_result()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplanIn {
    #[serde(default)]
    pub reason: String,
}
impl Input for ReplanIn {
    fn validate(&mut self) -> AppResult<()> {
        self.reason = self.reason.trim().to_string();
        if self.reason.is_empty() {
            return Err(AppError::invalid(
                "reason",
                "explain why the roadmap is being replanned",
            ));
        }
        if self.reason.chars().count() > 200 {
            return Err(AppError::invalid("reason", "at most 200 characters"));
        }
        Ok(())
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ResourcesIn {
    #[serde(default)]
    pub step_id: i64,
}
impl Input for ResourcesIn {
    fn validate(&mut self) -> AppResult<()> {
        if self.step_id < 0 {
            return Err(AppError::invalid(
                "step_id",
                "must be a step_id from get_progress, or 0 for the next step",
            ));
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Default, Debug)]
pub struct GapsOut {
    pub goal: String,
    pub coverage_pct: i32,
    pub met: usize,
    pub partial: usize,
    pub missing: usize,
    #[serde(rename = "implied_prerequisites")]
    pub implied: usize,
    pub gaps: Vec<GapItem>,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct GapItem {
    pub skill: String,
    pub current: String,
    pub target: String,
    pub status: String,
    #[serde(
        rename = "implied_prerequisite",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub implied: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_by: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct StepOut {
    pub step_id: i64,
    pub position: i32,
    pub title: String,
    pub skill: String,
    pub from_level: String,
    pub target_level: String,
    pub status: String,
    pub estimated_hours: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub assignment: String,
    #[serde(
        rename = "assignment_brief",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub brief: String,
    #[serde(rename = "waiting_for", default, skip_serializing_if = "Vec::is_empty")]
    pub pending: Vec<String>,
    #[serde(
        rename = "completion_criteria",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub completion: String,
}

#[derive(Serialize, Deserialize, Default, Debug)]
pub struct PathOut {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub goal: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale: bool,
    #[serde(rename = "percent_complete", default)]
    pub percent: i32,
    #[serde(default)]
    pub completed: i32,
    #[serde(default)]
    pub total: i32,
    #[serde(default)]
    pub hours_left: i32,
    #[serde(rename = "next_step", default, skip_serializing_if = "Option::is_none")]
    pub next: Option<StepOut>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<StepOut>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<Changes>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub needs_setup: String,
}

#[derive(Serialize, Deserialize, Default, Debug)]
pub struct Changes {
    pub kept: Vec<String>,
    pub added: Vec<String>,
    pub dropped: Vec<String>,
    #[serde(rename = "preserved_history")]
    pub preserved: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct UpdateProgressOut {
    pub step_id: i64,
    pub title: String,
    pub from: String,
    pub to: String,
    pub changed: bool,
    #[serde(rename = "next_step", default, skip_serializing_if = "Option::is_none")]
    pub next: Option<StepOut>,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct ResourcesOut {
    pub step_id: i64,
    pub skill: String,
    pub resources: Vec<Resource>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    pub library_url: String,
}

pub fn step_out(p: &Path, st: &Step, detail: bool) -> StepOut {
    let mut o = StepOut {
        step_id: st.id,
        position: st.position,
        title: st.title.clone(),
        skill: st.skill_name.clone(),
        from_level: st.from_level.to_string(),
        target_level: st.target_level.to_string(),
        status: st.status.as_str().into(),
        estimated_hours: st.estimated_hours,
        pending: p
            .pending_prereqs(st)
            .iter()
            .map(|s| s.skill_name.clone())
            .collect(),
        ..Default::default()
    };
    if detail {
        o.assignment = st.assignment.title.clone();
        o.brief = st.assignment.brief.clone();
        o.completion = st.completion_criteria.clone();
    }
    o
}

pub fn path_out(p: &Path, with_steps: bool) -> PathOut {
    let s = p.stats();
    PathOut {
        version: p.version,
        goal: p.goal_title.clone(),
        percent: s.percent,
        completed: s.completed,
        total: s.total,
        hours_left: s.hours_total - s.hours_done,
        next: p.next().map(|n| step_out(p, n, true)),
        steps: if with_steps {
            p.steps.iter().map(|st| step_out(p, st, false)).collect()
        } else {
            vec![]
        },
        ..Default::default()
    }
}

fn changes_out(s: &Summary) -> Changes {
    let n = |cs: &[roadmap::Change]| {
        cs.iter()
            .map(|c| format!("{} ({})", c.name, c.note))
            .collect()
    };
    Changes {
        kept: n(&s.kept),
        added: n(&s.added),
        dropped: n(&s.dropped),
        preserved: n(&s.preserved),
    }
}

fn status_label(s: Status) -> String {
    s.as_str().replace('_', " ")
}

const SCHEMA_NONE: &str = r#"{"type":"object","properties":{},"additionalProperties":false}"#;
const SCHEMA_REASON: &str = r#"{"type":"object","properties":{"reason":{"type":"string","maxLength":200,"description":"Why the roadmap is (re)generated"}},"additionalProperties":false}"#;
const SCHEMA_REPLAN: &str = r#"{"type":"object","properties":{"reason":{"type":"string","maxLength":200,"description":"Why the roadmap is replanned"}},"required":["reason"],"additionalProperties":false}"#;
const SCHEMA_PROGRESS: &str = r#"{"type":"object","properties":{"include_steps":{"type":"boolean","description":"Include every step, not only the next one"}},"additionalProperties":false}"#;
const SCHEMA_UPDATE: &str = r#"{"type":"object","properties":{"step_id":{"type":"integer"},"status":{"type":"string","enum":["not_started","in_progress","completed","blocked","skipped"]},"note":{"type":"string","maxLength":300}},"required":["step_id","status"],"additionalProperties":false}"#;
const SCHEMA_RESOURCES: &str = r#"{"type":"object","properties":{"step_id":{"type":"integer","description":"A step_id from get_progress; 0 or omitted means the next step"}},"additionalProperties":false}"#;
const SCHEMA_EVAL: &str = r#"{"type":"object","properties":{"step_id":{"type":"integer"},"submission":{"type":"string","description":"The learner's code or text, verbatim"}},"required":["step_id","submission"],"additionalProperties":false}"#;

async fn analyze_gaps(d: &Domain, uid: i64, _: NoArgs) -> AppResult<GapsOut> {
    let an = match d.roadmaps.analyze(uid).await {
        Err(AppError::NotFound) => {
            return Err(AppError::invalid(
                "goal",
                "the user has not selected a goal yet",
            ));
        }
        r => r?,
    };
    let r = &an.result;
    let gaps = r
        .gaps()
        .into_iter()
        .map(|it| GapItem {
            skill: it.name.clone(),
            current: it.current.to_string(),
            target: it.target.to_string(),
            status: it.status.as_str().into(),
            implied: it.implied,
            required_by: it
                .required_by
                .iter()
                .filter_map(|id| r.item(*id).map(|o| o.name.clone()))
                .collect(),
        })
        .collect();
    Ok(GapsOut {
        goal: an.goal.title,
        coverage_pct: r.coverage_pct,
        met: r.met,
        partial: r.partial,
        missing: r.missing,
        implied: r.implied,
        gaps,
    })
}

async fn generate_path(d: &Domain, uid: i64, input: GeneratePathIn) -> AppResult<PathOut> {
    match d.roadmaps.active(uid).await {
        Ok(p) => Ok(path_out(&p, true)),
        Err(AppError::NotFound) => {
            let reason = if input.reason.is_empty() {
                "generated by mentor".to_string()
            } else {
                input.reason
            };
            Ok(path_out(&d.roadmaps.build(uid, &reason).await?, true))
        }
        Err(e) => Err(e),
    }
}

async fn get_progress(d: &Domain, uid: i64, input: GetProgressIn) -> AppResult<PathOut> {
    match d.roadmaps.active(uid).await {
        Err(AppError::NotFound) => Ok(PathOut {
            needs_setup: "no roadmap yet; call generate_learning_path".into(),
            ..Default::default()
        }),
        Err(e) => Err(e),
        Ok(p) => {
            let mut out = path_out(&p, input.include_steps);
            out.stale = d.roadmaps.stale(uid, &p).await.unwrap_or(false);
            Ok(out)
        }
    }
}

async fn update_progress(
    d: &Domain,
    uid: i64,
    input: UpdateProgressIn,
) -> AppResult<UpdateProgressOut> {
    let to = Status::parse(&input.status)
        .ok_or_else(|| AppError::invalid("status", "unknown status"))?;
    if to == Status::Completed && !d.assignments.has_passed(uid, input.step_id).await? {
        return Err(AppError::conflict(
            "no passing assignment evaluation for this step; the agent may not mark it complete",
        ));
    }
    let res = d
        .roadmaps
        .transition(
            uid,
            TransitionInput {
                step_id: input.step_id,
                to,
                expected: None,
                origin: "agent".into(),
                note: input.note,
            },
        )
        .await?;
    let next = d
        .roadmaps
        .active(uid)
        .await
        .ok()
        .and_then(|p| p.next().map(|n| step_out(&p, n, false)));
    Ok(UpdateProgressOut {
        step_id: res.step.id,
        title: res.step.title,
        from: res.from.as_str().into(),
        to: res.step.status.as_str().into(),
        changed: res.changed,
        next,
    })
}

/// Starting or completing (which needs a pass) runs at once; moving a step back, blocking or
/// skipping it discards visible progress, so the user decides.
async fn propose_update(d: &Domain, uid: i64, input: UpdateProgressIn) -> AppResult<Proposal> {
    let to = Status::parse(&input.status).unwrap_or(Status::NotStarted);
    if matches!(to, Status::InProgress | Status::Completed) {
        return Ok(Proposal::default());
    }
    let p = d.roadmaps.active(uid).await?;
    let st = p.step(input.step_id).ok_or(AppError::NotFound)?;
    if st.status == to {
        return Ok(Proposal::default());
    }
    Ok(Proposal {
        needed: true,
        summary: format!(
            "Change {:?} from {} to {}",
            st.title,
            status_label(st.status),
            status_label(to)
        ),
    })
}

async fn evaluate(d: &Domain, uid: i64, input: EvaluateIn) -> AppResult<Evaluation> {
    d.assignments
        .submit(uid, input.step_id, &input.submission)
        .await
}

async fn replan(d: &Domain, uid: i64, input: ReplanIn) -> AppResult<PathOut> {
    let p = d.roadmaps.build(uid, &input.reason).await?;
    let mut out = path_out(&p, false);
    out.changes = Some(changes_out(&p.summary));
    Ok(out)
}

async fn propose_replan(d: &Domain, uid: i64, input: ReplanIn) -> AppResult<Proposal> {
    match d.roadmaps.active(uid).await {
        Err(AppError::NotFound) => Ok(Proposal {
            needed: true,
            summary: format!("Create a roadmap ({})", input.reason),
        }),
        Err(e) => Err(e),
        Ok(p) => Ok(Proposal {
            needed: true,
            summary: format!(
                "Replan: replace roadmap v{} with a new version ({})",
                p.version, input.reason
            ),
        }),
    }
}

async fn resources(d: &Domain, uid: i64, input: ResourcesIn) -> AppResult<ResourcesOut> {
    let cat = d.library.as_ref().ok_or(AppError::NotFound)?;
    let p = d.roadmaps.active(uid).await?;
    let st = if input.step_id == 0 {
        p.next()
    } else {
        p.step(input.step_id)
    }
    .ok_or(AppError::NotFound)?;
    let (res, from) = cat.for_skill(&d.graph, st.skill_id);
    let note = if from.is_empty() {
        String::new()
    } else {
        format!(
            "no references specific to {}; these are for {from}",
            st.skill_name
        )
    };
    Ok(ResourcesOut {
        step_id: st.id,
        skill: st.skill_name.clone(),
        resources: res,
        note,
        library_url: format!("/library?step={}", st.id),
    })
}

/// The mentor's tools over the domain services.
pub fn tools(d: Domain) -> Registry {
    let mut list = vec![
        tool(
            "analyze_skill_gaps",
            "Deterministic gap analysis of the user's skills against their active goal, using the skill graph. Returns coverage and unmet skills in learning order.",
            SCHEMA_NONE,
            false,
            |d, u, i| Box::pin(analyze_gaps(d, u, i)),
        ),
        tool(
            "generate_learning_path",
            "Create a roadmap for the active goal if none exists, or return the current one. Use replan_learning_path to rebuild an existing roadmap.",
            SCHEMA_REASON,
            true,
            |d, u, i| Box::pin(generate_path(d, u, i)),
        ),
        tool(
            "get_progress",
            "Current roadmap progress: completion, next recommended step (with its assignment) and optionally all steps with step_id values.",
            SCHEMA_PROGRESS,
            false,
            |d, u, i| Box::pin(get_progress(d, u, i)),
        ),
        confirm_when(
            tool(
                "update_progress",
                "Change a step's status. Marking a step completed requires a passing assignment evaluation for that step; otherwise ask the user to submit their work or complete it themselves in the UI.",
                SCHEMA_UPDATE,
                true,
                |d, u, i| Box::pin(update_progress(d, u, i)),
            ),
            |d, u, i| Box::pin(propose_update(d, u, i)),
        ),
        tool(
            "evaluate_assignment",
            "Evaluate the learner's submission for a step against its rubric. Returns score, pass/fail, strengths, issues and recommendations. Does not execute code.",
            SCHEMA_EVAL,
            true,
            |d, u, i| Box::pin(evaluate(d, u, i)),
        ),
        confirm_when(
            tool(
                "replan_learning_path",
                "Rebuild the roadmap for the current goal and skills, carrying completed work forward. Returns what was kept, added, dropped and preserved.",
                SCHEMA_REPLAN,
                true,
                |d, u, i| Box::pin(replan(d, u, i)),
            ),
            |d, u, i| Box::pin(propose_replan(d, u, i)),
        ),
    ];
    if d.library.is_some() {
        list.push(tool(
            "get_learning_resources",
            "Curated, link-checked tutorials, docs and practice for a roadmap step (default: the next step). Recommend ONLY these links; never invent URLs.",
            SCHEMA_RESOURCES,
            false,
            |d, u, i| Box::pin(resources(d, u, i)),
        ));
    }
    let order = list.iter().map(|t| t.spec.name.clone()).collect();
    Registry {
        domain: d,
        tools: list.into_iter().map(|t| (t.spec.name.clone(), t)).collect(),
        order,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_is_strict() {
        let ok: UpdateProgressIn =
            decode(&raw_json(r#"{"step_id":3,"status":"skipped"}"#)).unwrap();
        assert_eq!(ok.step_id, 3);
        for bad in [
            r#"{"step_id":3,"status":"skipped","user_id":9}"#,
            r#"{"step_id":"x","status":"skipped"}"#,
            r#"{"step_id":3,"status":"done"}"#,
            "{oops",
        ] {
            assert!(
                matches!(
                    decode::<UpdateProgressIn>(&raw_json(bad)),
                    Err(ToolError::BadArguments(_))
                ),
                "{bad}"
            );
        }
        let empty: GetProgressIn = decode(&raw_json("null")).unwrap();
        assert!(!empty.include_steps);
        assert!(decode::<ReplanIn>(&raw_json(r#"{"reason":"  "}"#)).is_err());
    }

    #[test]
    fn schemas_are_valid_json() {
        for s in [
            SCHEMA_NONE,
            SCHEMA_REASON,
            SCHEMA_REPLAN,
            SCHEMA_PROGRESS,
            SCHEMA_UPDATE,
            SCHEMA_RESOURCES,
            SCHEMA_EVAL,
        ] {
            let v: serde_json::Value = serde_json::from_str(s).unwrap();
            assert_eq!(v["additionalProperties"], false);
        }
    }
}
