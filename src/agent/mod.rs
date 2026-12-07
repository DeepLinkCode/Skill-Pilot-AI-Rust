//! The SkillPilot Mentor: one bounded tool-calling agent over the domain services, with a
//! deterministic, labelled fallback and user approval for destructive changes.

pub mod fallback;
pub mod tools;

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sqlx::{PgPool, Row, types::Json};

use crate::apperr::{AppError, AppResult};
use crate::assignments::ProviderFor;
use crate::goals;
use crate::llm::{
    self, Kind, LlmError, Message as LlmMessage, Request, Role, Span, Trace, progress, raw_json,
    raw_string,
};
use crate::profile;
use crate::roadmap;
pub use fallback::{Intent, classify_intent};
pub use tools::{Domain, Registry, ToolError};

pub const MAX_MESSAGE: usize = 4000;
/// How long a proposed change stays approvable.
pub const ACTION_TTL_HOURS: i64 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Llm,
    Fallback,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Llm => "llm",
            Mode::Fallback => "fallback",
        }
    }
}

/// One tool call, for display and audit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolExecution {
    pub name: String,
    pub arguments: Box<RawValue>,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Box<RawValue>>,
    #[serde(default)]
    pub duration_ms: i64,
    /// The call became a proposal and has not run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending: bool,
}

/// A change the mentor proposed that runs only after the user approves it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Action {
    pub id: i64,
    pub tool: String,
    pub arguments: Box<RawValue>,
    pub summary: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Box<RawValue>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    pub created_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default)]
pub struct Reply {
    pub message_id: i64,
    pub content: String,
    pub mode: Mode,
    pub provider: String,
    pub model: String,
    pub tools: Vec<ToolExecution>,
    /// Explains a fallback or degraded response.
    pub notice: String,
    pub trace: Vec<Span>,
    pub actions: Vec<Action>,
    pub created_at: Option<DateTime<Utc>>,
}

/// A persisted chat message with its run metadata.
#[derive(Debug, Clone, Default)]
pub struct Message {
    pub id: i64,
    pub role: String,
    pub content: String,
    pub mode: Mode,
    pub tools: Vec<ToolExecution>,
    pub notice: String,
    pub trace: Vec<Span>,
    pub actions: Vec<Action>,
    pub created_at: Option<DateTime<Utc>>,
}

impl Message {
    pub fn from_reply(r: &Reply) -> Self {
        Message {
            id: r.message_id,
            role: "assistant".into(),
            content: r.content.clone(),
            mode: r.mode,
            tools: r.tools.clone(),
            notice: r.notice.clone(),
            trace: r.trace.clone(),
            actions: r.actions.clone(),
            created_at: r.created_at,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub max_tool_calls: usize,
    /// Total time spent waiting for the LLM in one turn.
    pub budget: Duration,
    pub history_turns: i64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_tool_calls: 4,
            budget: Duration::from_secs(60),
            history_turns: 8,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RunStats {
    pub total: i64,
    pub llm: i64,
    pub fallback: i64,
    pub tool_calls: i64,
    pub last_error: String,
    pub last_at: Option<DateTime<Utc>>,
}

pub struct Mentor {
    pool: PgPool,
    tools: Arc<Registry>,
    profiles: profile::Store,
    goals: goals::Store,
    roadmaps: roadmap::Service,
    provider: ProviderFor,
    cfg: Config,
}

const SYSTEM_PROMPT: &str = "You are SkillPilot Mentor, an engineering learning coach inside the SkillPilot app.
Facts about the learner (profile, goal, gaps, roadmap) come ONLY from the context block and tool results. Never invent skills, levels, experience or progress.
Use tools to read or change state:
- analyze_skill_gaps: what is missing for the goal (deterministic).
- get_progress: roadmap status and the next step (call with include_steps=true to see step_id values).
- get_learning_resources: curated tutorials and docs for a step. When recommending reading, use ONLY these links and mention the Learning Library page.
- generate_learning_path / replan_learning_path: create or rebuild the roadmap.
- update_progress: change a step status. You may only mark a step completed after evaluate_assignment returned passed=true.
Replanning, and moving a step back, blocking or skipping it, need the user's approval: such calls return status \"awaiting_user_approval\" and nothing changes until they click Approve. Say so plainly; never claim the change happened.
- evaluate_assignment: review a submission the learner pasted, against the step rubric. Pass the submission verbatim.
When asked for a coding challenge, base it on the next step's assignment and skill; make it concrete, with acceptance criteria.
Be concise (under 250 words), practical and specific. Use short paragraphs or bullet lists. Do not claim you ran code.";

pub fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        s.chars().take(n).collect::<String>() + "…"
    } else {
        s.to_string()
    }
}

/// `raw` if it is valid JSON, else the text as a JSON string.
fn safe_json(raw: &RawValue) -> Box<RawValue> {
    if serde_json::from_str::<serde_json::Value>(raw.get()).is_ok() {
        raw.to_owned()
    } else {
        raw_string(raw.get())
    }
}

impl Mentor {
    pub fn new(
        pool: PgPool,
        tools: Arc<Registry>,
        profiles: profile::Store,
        goals: goals::Store,
        roadmaps: roadmap::Service,
        provider: ProviderFor,
        cfg: Config,
    ) -> Self {
        Self {
            pool,
            tools,
            profiles,
            goals,
            roadmaps,
            provider,
            cfg,
        }
    }

    pub fn tools(&self) -> &Registry {
        &self.tools
    }

    /// Handles one user message end to end and persists the conversation and run metadata.
    pub async fn respond(&self, user_id: i64, text: &str) -> AppResult<Reply> {
        let text = text.trim();
        if text.is_empty() {
            return Err(AppError::invalid(
                "message",
                "type a question for the mentor",
            ));
        }
        if text.chars().count() > MAX_MESSAGE {
            return Err(AppError::invalid(
                "message",
                format!("must be at most {MAX_MESSAGE} characters"),
            ));
        }
        let history = self.history(user_id, self.cfg.history_turns).await?;
        sqlx::query("INSERT INTO agent_messages (user_id, role, content) VALUES ($1, 'user', $2)")
            .bind(user_id)
            .bind(text)
            .execute(&self.pool)
            .await?;

        let start = Instant::now();
        let trace = Arc::new(Trace::new());
        let provider = (self.provider)(user_id).await;
        let mut reply = Reply {
            mode: Mode::Llm,
            provider: provider.name(),
            ..Default::default()
        };
        let res = llm::trace::with_trace(
            trace.clone(),
            self.run_llm(user_id, provider.as_ref(), &history, text, &mut reply),
        )
        .await;
        let mut err_text = String::new();
        if let Err(e) = res {
            tracing::warn!(
                user = user_id,
                kind = e.kind.as_str(),
                "mentor: llm path failed, using fallback"
            );
            progress(format!(
                "{} Answering with SkillPilot's deterministic fallback…",
                llm::user_message(Some(e.kind))
            ));
            let executed = !reply.tools.is_empty();
            let fb_start = Instant::now();
            let detail = if executed {
                "reported tools that already ran (not re-run)".to_string()
            } else {
                format!("intent: {}", classify_intent(text).as_str())
            };
            llm::trace::with_trace(trace.clone(), self.fallback(user_id, text, &mut reply)).await;
            trace.add(
                "fallback",
                "deterministic fallback",
                fb_start,
                None,
                &detail,
            );
            reply.notice = format!(
                "{} {}",
                llm::user_message(Some(e.kind)),
                if executed {
                    "Actions already performed were kept; this answer was produced by SkillPilot's deterministic fallback."
                } else {
                    "This answer was produced by SkillPilot's deterministic fallback (no AI)."
                }
            );
            reply.provider = provider.name();
            err_text = truncate(&e.to_string(), 500);
        }
        reply.trace = trace.spans();

        let mut tx = self.pool.begin().await?;
        let row = sqlx::query("INSERT INTO agent_messages (user_id, role, content, mode) VALUES ($1, 'assistant', $2, $3) RETURNING id, created_at")
            .bind(user_id)
            .bind(&reply.content)
            .bind(reply.mode.as_str())
            .fetch_one(&mut *tx)
            .await?;
        reply.message_id = row.get(0);
        reply.created_at = Some(row.get(1));
        let error = if reply.notice.is_empty() {
            err_text
        } else {
            reply.notice.clone()
        };
        sqlx::query(
            "INSERT INTO agent_runs (user_id, message_id, mode, provider, model, tool_calls, error, latency_ms, trace)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(user_id)
        .bind(reply.message_id)
        .bind(reply.mode.as_str())
        .bind(&reply.provider)
        .bind(&reply.model)
        .bind(Json(&reply.tools))
        .bind(&error)
        .bind(start.elapsed().as_millis() as i32)
        .bind(Json(&reply.trace))
        .execute(&mut *tx)
        .await?;
        for a in &mut reply.actions {
            let r = sqlx::query("INSERT INTO agent_actions (user_id, message_id, tool, arguments, summary) VALUES ($1, $2, $3, $4, $5) RETURNING id, created_at")
                .bind(user_id)
                .bind(reply.message_id)
                .bind(&a.tool)
                .bind(Json(&a.arguments))
                .bind(&a.summary)
                .fetch_one(&mut *tx)
                .await?;
            a.id = r.get(0);
            a.created_at = Some(r.get(1));
        }
        tx.commit().await?;
        Ok(reply)
    }

    /// The bounded tool-calling loop. On error, `reply` still carries the executed tools.
    async fn run_llm(
        &self,
        user_id: i64,
        p: &dyn llm::Provider,
        history: &[Message],
        text: &str,
        reply: &mut Reply,
    ) -> Result<(), LlmError> {
        if p.disabled() {
            return Err(LlmError::new(Kind::Disabled, "no provider configured"));
        }
        let deadline = Instant::now() + self.cfg.budget;
        progress("Reading your profile, goal and roadmap…");
        let snapshot = self
            .context(user_id)
            .await
            .map_err(|e| LlmError::new(Kind::Unavailable, format!("context: {e}")))?;
        let mut msgs = vec![LlmMessage::new(
            Role::System,
            format!("{SYSTEM_PROMPT}\n\n<context>\n{snapshot}\n</context>"),
        )];
        for h in history {
            msgs.push(LlmMessage::new(
                if h.role == "assistant" {
                    Role::Assistant
                } else {
                    Role::User
                },
                h.content.clone(),
            ));
        }
        msgs.push(LlmMessage::new(Role::User, text));
        let base_len = msgs.len();
        let model = llm::model_of(&p.name()).to_string();
        let mut calls = 0usize;
        loop {
            let budget_spent = calls >= self.cfg.max_tool_calls;
            let tools = if budget_spent {
                vec![]
            } else {
                self.tools.specs()
            };
            progress(if msgs.len() > base_len {
                format!("Sending tool results back to {model}…")
            } else {
                format!("Asking {model}…")
            });
            let started = Instant::now();
            let span = llm::trace().map(|t| (t.begin("llm", &model, started), t));
            let remaining = deadline.saturating_duration_since(Instant::now());
            let req = Request {
                messages: msgs.clone(),
                tools,
                temperature: 0.3,
                max_tokens: 900,
                json: false,
            };
            let resp = match tokio::time::timeout(remaining, p.generate(req)).await {
                Ok(r) => r,
                Err(_) => Err(LlmError::new(Kind::Timeout, "agent time budget exhausted")),
            };
            if let Some((i, t)) = &span {
                let detail = match &resp {
                    Err(_) => String::new(),
                    Ok(r) if !r.tool_calls.is_empty() => {
                        format!("requested {} tool call(s)", r.tool_calls.len())
                    }
                    Ok(_) if budget_spent => "final answer (tool budget used)".into(),
                    Ok(_) => "final answer".into(),
                };
                t.finish(
                    *i,
                    started,
                    resp.as_ref().err().map(LlmError::label),
                    &detail,
                );
            }
            let resp = resp?;
            if !resp.model.is_empty() {
                reply.model = resp.model.clone();
            }
            if resp.tool_calls.is_empty() {
                let content = resp.content.trim();
                if content.is_empty() {
                    return Err(LlmError::new(Kind::InvalidOutput, "empty final answer"));
                }
                reply.content = truncate(content, 6000);
                return Ok(());
            }
            if budget_spent {
                return Err(LlmError::new(
                    Kind::InvalidOutput,
                    "model kept requesting tools after the limit",
                ));
            }
            let mut asst = LlmMessage::new(Role::Assistant, resp.content.clone());
            asst.tool_calls = resp.tool_calls.clone();
            msgs.push(asst);
            for tc in &resp.tool_calls {
                let result = if calls >= self.cfg.max_tool_calls {
                    reply.tools.push(ToolExecution {
                        name: tc.name.clone(),
                        arguments: safe_json(&tc.arguments),
                        ok: false,
                        error: "skipped: tool call limit reached".into(),
                        result: None,
                        duration_ms: 0,
                        pending: false,
                    });
                    r#"{"error":"tool call limit reached for this message; answer with the information you have"}"#.to_string()
                } else {
                    calls += 1;
                    let ex = self.call(user_id, &tc.name, &tc.arguments, reply).await;
                    if ex.ok {
                        ex.result
                            .map(|r| r.get().to_string())
                            .unwrap_or_else(|| "{}".into())
                    } else {
                        serde_json::json!({ "error": ex.error }).to_string()
                    }
                };
                let mut m = LlmMessage::new(Role::Tool, result);
                m.tool_call_id = tc.id.clone();
                msgs.push(m);
            }
        }
    }

    /// Runs one requested tool. Calls needing approval become pending actions instead.
    pub(crate) async fn call(
        &self,
        user_id: i64,
        name: &str,
        args: &RawValue,
        reply: &mut Reply,
    ) -> ToolExecution {
        match self.tools.propose(user_id, name, args).await {
            Err(e) => {
                let ex = ToolExecution {
                    name: name.into(),
                    arguments: safe_json(args),
                    ok: false,
                    error: e.message(),
                    result: None,
                    duration_ms: 0,
                    pending: false,
                };
                reply.tools.push(ex.clone());
                ex
            }
            Ok(p) if p.needed => {
                progress(format!("Preparing {name} for your approval…"));
                reply.actions.push(Action {
                    id: 0,
                    tool: name.into(),
                    arguments: safe_json(args),
                    summary: p.summary.clone(),
                    status: "pending".into(),
                    result: None,
                    error: String::new(),
                    created_at: None,
                });
                let result = serde_json::json!({
                    "status": "awaiting_user_approval",
                    "summary": p.summary,
                    "note": "Nothing has changed yet. Tell the user to approve or reject it with the buttons under your reply."
                });
                let ex = ToolExecution {
                    name: name.into(),
                    arguments: safe_json(args),
                    ok: true,
                    error: String::new(),
                    result: Some(raw_json(&result.to_string())),
                    duration_ms: 0,
                    pending: true,
                };
                reply.tools.push(ex.clone());
                ex
            }
            Ok(_) => {
                progress(format!("Running tool {name}…"));
                let ex = self.execute(user_id, name, args).await;
                reply.tools.push(ex.clone());
                ex
            }
        }
    }

    async fn execute(&self, user_id: i64, name: &str, args: &RawValue) -> ToolExecution {
        let start = Instant::now();
        let r = self.tools.execute(user_id, name, args).await;
        let mut ex = ToolExecution {
            name: name.into(),
            arguments: safe_json(args),
            ok: false,
            error: String::new(),
            result: None,
            duration_ms: start.elapsed().as_millis() as i64,
            pending: false,
        };
        if let Some(t) = llm::trace() {
            t.add(
                "tool",
                name,
                start,
                r.as_ref().err().map(|_| "tool error".to_string()),
                "",
            );
        }
        match r {
            Ok(v) => {
                ex.ok = true;
                ex.result = Some(raw_json(&v.to_string()));
            }
            Err(e) => {
                if !e.expected() {
                    tracing::error!(tool = name, err = %e, "mentor: tool failed");
                }
                ex.error = e.message();
            }
        }
        ex
    }

    /// A compact, factual snapshot of the learner for the system prompt. User strings are data.
    async fn context(&self, user_id: i64) -> AppResult<String> {
        let p = self.profiles.get(user_id).await?;
        let dash = |s: &str| {
            if s.is_empty() {
                "—".to_string()
            } else {
                s.to_string()
            }
        };
        let mut b = format!(
            "Learner: {} | role: {} | experience: {:.1} years | {} h/week | style: {}\n",
            p.display_name,
            dash(&p.job_title),
            p.experience_years,
            p.hours_per_week,
            p.learning_style
        );
        if !p.career_goal.is_empty() {
            b.push_str(&format!("Stated career goal: {}\n", p.career_goal));
        }
        let us = self.profiles.skills(user_id).await?;
        let skills: Vec<String> = us
            .iter()
            .map(|s| format!("{}={}", s.name, s.proficiency))
            .collect();
        b.push_str(&format!(
            "Self-reported skills: {}\n",
            if skills.is_empty() {
                "none yet".into()
            } else {
                skills.join(", ")
            }
        ));
        let an = match self.roadmaps.analyze(user_id).await {
            Err(AppError::NotFound) => {
                b.push_str("Active goal: none selected\n");
                return Ok(b);
            }
            r => r?,
        };
        let r = &an.result;
        b.push_str(&format!(
            "Active goal: {} ({}) — coverage {}%, {} met, {} partial, {} missing, {} implied prerequisites\n",
            an.goal.title, an.goal.kind, r.coverage_pct, r.met, r.partial, r.missing, r.implied
        ));
        let path = match self.roadmaps.active(user_id).await {
            Err(AppError::NotFound) => {
                b.push_str("Roadmap: not generated yet\n");
                return Ok(b);
            }
            r => r?,
        };
        let st = path.stats();
        b.push_str(&format!(
            "Roadmap v{}: {}/{} steps completed ({}%)\n",
            path.version, st.completed, st.total, st.percent
        ));
        for s in &path.steps {
            b.push_str(&format!(
                "  [step_id={}] #{} {} — {} → {} — {}\n",
                s.id,
                s.position,
                s.skill_name,
                s.from_level,
                s.target_level,
                s.status.as_str()
            ));
        }
        if let Some(n) = path.next() {
            b.push_str(&format!(
                "Next recommended step: step_id={} {:?}; assignment: {}\n",
                n.id, n.title, n.assignment.title
            ));
        }
        let _ = &self.goals;
        Ok(b)
    }

    /// The last `n` messages in chronological order, with run metadata and actions.
    pub async fn history(&self, user_id: i64, n: i64) -> AppResult<Vec<Message>> {
        let rows = sqlx::query(
            "SELECT * FROM (
                SELECT am.id, am.role, am.content, am.mode, COALESCE(ar.tool_calls, '[]'::jsonb), COALESCE(ar.error, ''),
                       COALESCE(ar.trace, '[]'::jsonb), am.created_at
                FROM agent_messages am LEFT JOIN agent_runs ar ON ar.message_id = am.id
                WHERE am.user_id = $1 ORDER BY am.id DESC LIMIT $2) t ORDER BY id",
        )
        .bind(user_id)
        .bind(n)
        .fetch_all(&self.pool)
        .await?;
        let mut msgs: Vec<Message> = rows
            .iter()
            .map(|r| {
                let mode: String = r.get(3);
                Message {
                    id: r.get(0),
                    role: r.get(1),
                    content: r.get(2),
                    mode: if mode == "fallback" {
                        Mode::Fallback
                    } else {
                        Mode::Llm
                    },
                    tools: r
                        .try_get::<Json<Vec<ToolExecution>>, _>(4)
                        .map(|j| j.0)
                        .unwrap_or_default(),
                    notice: r.get(5),
                    trace: r
                        .try_get::<Json<Vec<Span>>, _>(6)
                        .map(|j| j.0)
                        .unwrap_or_default(),
                    actions: vec![],
                    created_at: Some(r.get(7)),
                }
            })
            .collect();
        let ids: Vec<i64> = msgs
            .iter()
            .filter(|m| m.role == "assistant")
            .map(|m| m.id)
            .collect();
        if !ids.is_empty() {
            let rows = sqlx::query(
                "SELECT message_id, id, tool, arguments, summary, status, result, error, created_at
                 FROM agent_actions WHERE user_id = $1 AND message_id = ANY($2) ORDER BY id",
            )
            .bind(user_id)
            .bind(&ids)
            .fetch_all(&self.pool)
            .await?;
            for r in rows {
                let a = scan_action(&r, 1);
                let mid: i64 = r.get(0);
                if let Some(m) = msgs.iter_mut().find(|m| m.id == mid) {
                    m.actions.push(a);
                }
            }
        }
        Ok(msgs)
    }

    /// Approves or rejects a pending action owned by `user_id`. Approval runs the tool through
    /// the same registry and domain rules; each action can be decided once.
    pub async fn decide(&self, user_id: i64, action_id: i64, approve: bool) -> AppResult<Action> {
        let mut tx = self.pool.begin().await?;
        let r = sqlx::query("SELECT id, tool, arguments, summary, status, result, error, created_at FROM agent_actions WHERE id = $1 AND user_id = $2 FOR UPDATE")
            .bind(action_id)
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(AppError::NotFound)?;
        let mut a = scan_action(&r, 0);
        if a.status != "pending" {
            return Err(AppError::conflict(format!(
                "this change was already {}",
                a.status
            )));
        }
        let expired = a
            .created_at
            .map(|c| Utc::now() - c > chrono::Duration::hours(ACTION_TTL_HOURS))
            .unwrap_or(false);
        a.status = if expired {
            "expired"
        } else if approve {
            "approved"
        } else {
            "rejected"
        }
        .into();
        sqlx::query("UPDATE agent_actions SET status = $2, decided_at = now() WHERE id = $1")
            .bind(a.id)
            .bind(&a.status)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        if a.status == "expired" {
            return Err(AppError::conflict(
                "this proposal expired; ask the mentor again",
            ));
        }
        if a.status != "approved" {
            return Ok(a);
        }
        let ex = self
            .execute(user_id, &a.tool.clone(), &a.arguments.clone())
            .await;
        if ex.ok {
            a.result = ex.result;
        } else {
            a.status = "failed".into();
            a.error = ex.error;
        }
        sqlx::query("UPDATE agent_actions SET status = $2, result = $3, error = $4 WHERE id = $1")
            .bind(a.id)
            .bind(&a.status)
            .bind(a.result.as_ref().map(Json))
            .bind(&a.error)
            .execute(&self.pool)
            .await?;
        Ok(a)
    }

    pub async fn stats(&self, user_id: i64) -> AppResult<RunStats> {
        let r = sqlx::query(
            "SELECT count(*), count(*) FILTER (WHERE mode = 'llm'), count(*) FILTER (WHERE mode = 'fallback'),
             COALESCE(sum(CASE WHEN jsonb_typeof(tool_calls) = 'array' THEN jsonb_array_length(tool_calls) END), 0)::bigint, max(created_at),
             COALESCE((SELECT error FROM agent_runs WHERE user_id = $1 AND error <> '' ORDER BY id DESC LIMIT 1), '')
             FROM agent_runs WHERE user_id = $1",
        )
        .bind(user_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(RunStats {
            total: r.get(0),
            llm: r.get(1),
            fallback: r.get(2),
            tool_calls: r.get(3),
            last_at: r.get(4),
            last_error: r.get(5),
        })
    }

    /// Deletes the conversation and its run logs.
    pub async fn clear(&self, user_id: i64) -> AppResult<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM agent_runs WHERE user_id = $1")
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM agent_messages WHERE user_id = $1")
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}

fn scan_action(r: &sqlx::postgres::PgRow, off: usize) -> Action {
    let args: Json<Box<RawValue>> = r.try_get(off + 2).unwrap_or_else(|_| Json(raw_json("{}")));
    let result: Option<Json<Box<RawValue>>> = r.try_get(off + 5).ok().flatten();
    let mut status: String = r.get(off + 4);
    let created: DateTime<Utc> = r.get(off + 7);
    if status == "pending" && Utc::now() - created > chrono::Duration::hours(ACTION_TTL_HOURS) {
        status = "expired".into();
    }
    Action {
        id: r.get(off),
        tool: r.get(off + 1),
        arguments: args.0,
        summary: r.get(off + 3),
        status,
        result: result.map(|j| j.0),
        error: r.get(off + 6),
        created_at: Some(created),
    }
}
