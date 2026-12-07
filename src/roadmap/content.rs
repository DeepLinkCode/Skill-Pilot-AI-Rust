//! Deterministic step content: titles, objectives, estimates and rubric assignments.

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

use crate::skills::{Graph, Level};

/// One rubric line used to evaluate an assignment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Criterion {
    pub id: String,
    pub description: String,
    pub weight: i32,
    /// Evidence hints for the deterministic fallback evaluator, not a substitute for running code.
    pub keywords: Vec<String>,
}

/// The practical exercise attached to a step.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Assignment {
    pub title: String,
    pub brief: String,
    pub deliverable: String,
    pub rubric: Vec<Criterion>,
}

/// Minimum rubric score (0–100) for an assignment to pass.
pub const PASS_SCORE: i32 = 70;

/// Learner preferences that shape generated content.
#[derive(Debug, Clone, Default)]
pub struct Prefs {
    pub learning_style: String,
    pub hours_per_week: i32,
}

/// The generated, deterministic body of a learning step.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Content {
    pub title: String,
    pub description: String,
    pub objectives: Vec<String>,
    pub estimated_hours: i32,
    pub assignment: Assignment,
    pub completion_criteria: String,
}

const HOURS_PER_LEVEL: [i32; 6] = [0, 4, 6, 10, 16, 24];

/// Effort of every level between `from` (exclusive) and `to` (inclusive).
pub fn estimate_hours(from: Level, to: Level) -> i32 {
    let start = (from.0 + 1).max(1);
    let end = to.0.min(5);
    let h: i32 = (start..=end).map(|l| HOURS_PER_LEVEL[l as usize]).sum();
    h.max(1)
}

fn level_objectives(l: i16) -> &'static [&'static str] {
    match l {
        1 => &[
            "Explain what {} is, which problems it solves and where it fits in a stack",
            "Set up a working {} environment and run a first example",
        ],
        2 => &[
            "Use the core features of {} to finish small tasks without a tutorial",
            "Read and modify existing {} code or configuration confidently",
        ],
        3 => &[
            "Design and build a small feature end-to-end with {}",
            "Apply common {} patterns and recognise the usual pitfalls",
            "Prove your {} work with tests or automated checks",
        ],
        4 => &[
            "Make and justify production trade-offs in {} (performance, reliability, security)",
            "Debug, profile and harden non-trivial {} systems",
        ],
        5 => &[
            "Set {} conventions for a team and review others' work",
            "Teach an advanced {} topic and explain its internals",
        ],
        _ => &[],
    }
}

fn style_phrase(s: &str) -> Option<&'static str> {
    Some(match s {
        "hands-on" => "Work through it by building: short reading, then code.",
        "reading" => {
            "Start from the official documentation and one in-depth article, then apply it."
        }
        "video" => "Start with a focused talk or course module, then apply it in code.",
        "mixed" => "Mix a short read or video with a hands-on exercise.",
        _ => return None,
    })
}

/// Builds deterministic content for raising `skill_id` from one level to another. `required_by`
/// names the goal skills depending on this one when it is an implied prerequisite.
pub fn generate(
    g: &Graph,
    skill_id: i32,
    from: Level,
    to: Level,
    required_by: &[i32],
    p: &Prefs,
) -> Content {
    let name = g.name(skill_id);
    let title = if from == Level::NONE && to <= Level::BASIC {
        format!("Get started with {name}")
    } else if from == Level::NONE {
        format!("Learn {name} to {to} level")
    } else {
        format!("Level up {name}: {from} → {to}")
    };
    let mut desc = if required_by.is_empty() {
        format!("Your goal needs {name} at {to} level; you are currently at {from}. ")
    } else {
        let names: Vec<String> = required_by.iter().map(|id| g.name(*id)).collect();
        format!(
            "Prerequisite step: {name} comes before {} in the skill graph. ",
            names.join(", ")
        )
    };
    if let Some(ph) = style_phrase(&p.learning_style) {
        desc.push_str(ph);
    }
    let mut objectives = Vec::new();
    let mut l = (from.0 + 1).max(1);
    while l <= to.0 && objectives.len() < 4 {
        for o in level_objectives(l) {
            if objectives.len() < 4 {
                objectives.push(o.replace("{}", &name));
            }
        }
        l += 1;
    }
    let assignment = assignment_for(skill_id, &name, to);
    let crit: Vec<&str> = assignment
        .rubric
        .iter()
        .map(|r| r.description.as_str())
        .collect();
    let completion_criteria = format!(
        "Submit the assignment and reach a rubric score of at least {PASS_SCORE}, or self-review against: {}.",
        crit.join("; ")
    );
    Content {
        title,
        description: desc,
        objectives,
        estimated_hours: estimate_hours(from, to),
        assignment,
        completion_criteria,
    }
}

fn c(id: &str, description: &str, weight: i32, keywords: &[&str]) -> Criterion {
    Criterion {
        id: id.into(),
        description: description.into(),
        weight,
        keywords: keywords.iter().map(|k| k.to_string()).collect(),
    }
}

fn assignment_for(skill_id: i32, name: &str, to: Level) -> Assignment {
    if let Some(a) = CURATED.get(&skill_id) {
        return a.clone();
    }
    let scope = if to >= Level::INTERMEDIATE {
        "a small but realistic feature"
    } else {
        "a small, self-contained exercise"
    };
    let token = name
        .split_whitespace()
        .next()
        .unwrap_or(name)
        .to_lowercase();
    Assignment {
        title: format!("{name} practice: {to} level"),
        brief: format!(
            "Build {scope} that uses {name} at {to} level. Paste the key code or configuration and a short explanation of your approach."
        ),
        deliverable:
            "Code or configuration excerpt (≤ 300 lines) plus a 5–10 sentence explanation.".into(),
        rubric: vec![
            c(
                "working",
                &format!("Shows concrete, working {name} code or configuration"),
                40,
                &[&token, "func", "class", "def", "select", "{"],
            ),
            c(
                "approach",
                "Explains the approach and at least one trade-off",
                25,
                &[
                    "because",
                    "trade-off",
                    "tradeoff",
                    "instead",
                    "approach",
                    "chose",
                ],
            ),
            c(
                "quality",
                "Handles errors or edge cases, or includes a test",
                20,
                &["error", "test", "edge", "validate", "assert", "fail"],
            ),
            c(
                "reflection",
                "Names a limitation or next improvement",
                15,
                &["improve", "next", "limitation", "would", "todo", "later"],
            ),
        ],
    }
}

fn a(title: &str, brief: &str, deliverable: &str, rubric: Vec<Criterion>) -> Assignment {
    Assignment {
        title: title.into(),
        brief: brief.into(),
        deliverable: deliverable.into(),
        rubric,
    }
}

/// Hand-written assignments for skills used by the demo goals.
static CURATED: LazyLock<HashMap<i32, Assignment>> = LazyLock::new(|| {
    HashMap::from([
        (
            52,
            a(
                "Idiomatic Go: a word-frequency CLI",
                "Write a Go program that reads text from stdin and prints the 10 most frequent words. Use a map, a slice of structs and sort.Slice or slices.SortFunc. Return errors instead of panicking.",
                "main.go plus a short explanation.",
                vec![
                    c(
                        "compiles",
                        "Complete Go program with package main and func main",
                        30,
                        &["package main", "func main"],
                    ),
                    c(
                        "data",
                        "Uses maps and slices idiomatically",
                        25,
                        &["map[", "[]", "append(", "sort", "slices."],
                    ),
                    c(
                        "errors",
                        "Handles errors explicitly (if err != nil)",
                        25,
                        &["err != nil", "error", "bufio"],
                    ),
                    c(
                        "explain",
                        "Explains design choices",
                        20,
                        &["because", "chose", "instead", "trade-off"],
                    ),
                ],
            ),
        ),
        (
            10002,
            a(
                "Table-driven tests in Go",
                "Write a function ParseLevel(s string) (int, error) that maps \"beginner\"…\"expert\" to 1–5, and a table-driven test covering valid input, mixed case and invalid input. Use t.Run subtests.",
                "level.go and level_test.go.",
                vec![
                    c(
                        "table",
                        "Uses a table of test cases",
                        30,
                        &["[]struct", "tests :=", "cases", "tt."],
                    ),
                    c("subtests", "Runs subtests with t.Run", 25, &["t.Run"]),
                    c(
                        "errors",
                        "Covers the error path",
                        25,
                        &["err == nil", "err != nil", "wantErr", "invalid"],
                    ),
                    c(
                        "assert",
                        "Clear failure messages (t.Errorf/t.Fatalf)",
                        20,
                        &["t.Errorf", "t.Fatalf", "got", "want"],
                    ),
                ],
            ),
        ),
        (
            10003,
            a(
                "A JSON HTTP endpoint with net/http",
                "Implement POST /skills with net/http (ServeMux patterns or chi) that decodes JSON, validates name (non-empty) and level (1–5), returns 201 with the created object or 400 with an error message. Add an httptest-based test.",
                "handler code, test and a short explanation.",
                vec![
                    c(
                        "handler",
                        "Implements an http.Handler / HandlerFunc",
                        25,
                        &[
                            "http.ResponseWriter",
                            "*http.Request",
                            "HandleFunc",
                            "Handle(",
                        ],
                    ),
                    c(
                        "json",
                        "Decodes and encodes JSON safely",
                        25,
                        &[
                            "json.NewDecoder",
                            "json.NewEncoder",
                            "json.Unmarshal",
                            "Content-Type",
                        ],
                    ),
                    c(
                        "validation",
                        "Validates input and returns proper status codes",
                        25,
                        &["StatusBadRequest", "400", "StatusCreated", "201"],
                    ),
                    c(
                        "test",
                        "Tests the handler with httptest",
                        25,
                        &["httptest", "NewRecorder", "NewRequest"],
                    ),
                ],
            ),
        ),
        (
            10001,
            a(
                "Bounded worker pool",
                "Process a slice of URLs (simulate work with time.Sleep) with at most 3 concurrent workers, collect results in order, and stop early when a context is cancelled.",
                "Go code plus an explanation of how you avoid leaks and races.",
                vec![
                    c(
                        "goroutines",
                        "Uses goroutines with a bounded concurrency limit",
                        30,
                        &[
                            "go func",
                            "semaphore",
                            "chan struct{}",
                            "errgroup",
                            "SetLimit",
                            "workers",
                        ],
                    ),
                    c(
                        "sync",
                        "Synchronises correctly (WaitGroup, channels, mutex)",
                        25,
                        &["sync.WaitGroup", "wg.", "<-", "sync.Mutex"],
                    ),
                    c(
                        "ctx",
                        "Honours context cancellation",
                        25,
                        &["ctx.Done()", "context.Context", "ctx.Err()"],
                    ),
                    c(
                        "explain",
                        "Explains leak and race avoidance",
                        20,
                        &["leak", "race", "-race", "because"],
                    ),
                ],
            ),
        ),
        (
            14,
            a(
                "Model and query learning progress in PostgreSQL",
                "Design tables for users, skills and user_skills (with proficiency 1–5 as a CHECK constraint), then write a query that lists each user's three strongest skills using a window function.",
                "DDL plus the query and a short explanation.",
                vec![
                    c(
                        "ddl",
                        "Tables with primary and foreign keys",
                        30,
                        &["create table", "primary key", "references"],
                    ),
                    c(
                        "constraints",
                        "Uses constraints to protect data",
                        20,
                        &["check", "not null", "unique"],
                    ),
                    c(
                        "query",
                        "Uses a window function or lateral join correctly",
                        30,
                        &["over (", "row_number", "rank()", "partition by", "lateral"],
                    ),
                    c(
                        "explain",
                        "Explains indexing or design choices",
                        20,
                        &["index", "because", "trade-off"],
                    ),
                ],
            ),
        ),
        (
            377,
            a(
                "Design a REST resource",
                "Design the REST API for a learning roadmap: list, get, create and update steps. Give methods, paths, status codes, an example request/response and how you version and paginate.",
                "API description (markdown) with examples.",
                vec![
                    c(
                        "resources",
                        "Resource-oriented paths and correct methods",
                        30,
                        &["get /", "post /", "patch /", "put /", "delete /"],
                    ),
                    c(
                        "status",
                        "Appropriate status codes",
                        25,
                        &["200", "201", "400", "404", "409"],
                    ),
                    c(
                        "examples",
                        "Example JSON request/response",
                        25,
                        &["{", "\":"],
                    ),
                    c(
                        "evolution",
                        "Addresses versioning or pagination",
                        20,
                        &["version", "/v1", "page", "cursor", "limit"],
                    ),
                ],
            ),
        ),
        (
            558,
            a(
                "Call a chat-completions API safely",
                "Write code that calls an OpenAI-compatible /chat/completions endpoint with a timeout, retries transient 429/5xx errors with backoff, and parses the reply. Never hard-code the API key.",
                "Code plus an explanation of failure handling.",
                vec![
                    c(
                        "request",
                        "Builds a correct chat-completions request",
                        25,
                        &["chat/completions", "messages", "model", "role"],
                    ),
                    c(
                        "timeout",
                        "Uses timeouts / context deadlines",
                        25,
                        &["timeout", "context.WithTimeout", "deadline"],
                    ),
                    c(
                        "retry",
                        "Retries only transient errors with backoff",
                        25,
                        &["429", "retry", "backoff", "5xx", "500"],
                    ),
                    c(
                        "secret",
                        "Reads the key from configuration/env",
                        25,
                        &["getenv", "env", "api_key", "authorization"],
                    ),
                ],
            ),
        ),
        (
            559,
            a(
                "Prompt for structured output",
                "Write a system prompt and a user prompt that make a model return a JSON object {score:int, passed:bool, issues:[string]} for a code review, plus the validation you would apply to the reply.",
                "The prompts and validation code or pseudo-code.",
                vec![
                    c(
                        "system",
                        "Clear system role and constraints",
                        25,
                        &["system", "you are", "must", "only"],
                    ),
                    c(
                        "schema",
                        "Specifies an exact output schema",
                        30,
                        &["json", "schema", "score", "passed"],
                    ),
                    c(
                        "validate",
                        "Validates the model reply before use",
                        30,
                        &["validate", "unmarshal", "parse", "range", "reject"],
                    ),
                    c(
                        "examples",
                        "Uses an example or delimiters",
                        15,
                        &["example", "```", "<", "delimit"],
                    ),
                ],
            ),
        ),
        (
            10004,
            a(
                "Implement a typed tool for an LLM",
                "Define a tool get_weather(city string) with a JSON schema, decode the model's tool-call arguments into a Go struct, validate them, execute, and return the result as a tool message. Reject unknown tools and malformed arguments.",
                "Go code plus an explanation of the validation.",
                vec![
                    c(
                        "schema",
                        "Declares the tool with a JSON schema",
                        25,
                        &["parameters", "properties", "\"type\"", "schema"],
                    ),
                    c(
                        "decode",
                        "Decodes arguments into a typed struct",
                        25,
                        &["json.Unmarshal", "struct", "DisallowUnknownFields"],
                    ),
                    c(
                        "validate",
                        "Validates arguments and rejects unknown tools",
                        30,
                        &["unknown tool", "invalid", "validate", "err != nil"],
                    ),
                    c(
                        "result",
                        "Returns the result as a tool message",
                        20,
                        &["tool_call_id", "role", "tool"],
                    ),
                ],
            ),
        ),
        (
            10005,
            a(
                "A bounded agent loop",
                "Sketch an agent loop that alternates model calls and tool executions, stops after N tool calls or a final answer, logs each step, and falls back to a deterministic answer when the model fails.",
                "Go code or detailed pseudo-code.",
                vec![
                    c(
                        "loop",
                        "Alternates model and tool calls",
                        25,
                        &["for ", "tool_calls", "loop"],
                    ),
                    c(
                        "bound",
                        "Enforces a maximum number of steps",
                        25,
                        &["max", "limit", "budget"],
                    ),
                    c(
                        "fallback",
                        "Has a deterministic fallback on failure",
                        30,
                        &["fallback", "err != nil", "timeout", "degrade"],
                    ),
                    c(
                        "observe",
                        "Records each step for observability",
                        20,
                        &["log", "trace", "record", "persist"],
                    ),
                ],
            ),
        ),
        (
            10006,
            a(
                "Live search with HTMX",
                "Build a search box that calls GET /search?q= with hx-get and hx-trigger=\"keyup changed delay:300ms\", swapping server-rendered results into a list. Explain what the server returns.",
                "HTML and handler code.",
                vec![
                    c(
                        "attrs",
                        "Uses hx-get / hx-target / hx-swap correctly",
                        35,
                        &["hx-get", "hx-target", "hx-swap"],
                    ),
                    c(
                        "trigger",
                        "Debounces input with hx-trigger",
                        25,
                        &["hx-trigger", "delay:"],
                    ),
                    c(
                        "server",
                        "Server returns an HTML fragment",
                        25,
                        &["fragment", "partial", "text/html", "template"],
                    ),
                    c(
                        "explain",
                        "Explains the interaction",
                        15,
                        &["because", "instead", "swap"],
                    ),
                ],
            ),
        ),
        (
            13,
            a(
                "Containerise a Go service",
                "Write a multi-stage Dockerfile for a Go HTTP service and a docker-compose.yml that adds PostgreSQL with a health check. Run as a non-root user.",
                "Dockerfile, docker-compose.yml and explanation.",
                vec![
                    c(
                        "multistage",
                        "Multi-stage build with a small runtime image",
                        30,
                        &["as build", "from ", "copy --from"],
                    ),
                    c(
                        "compose",
                        "Compose file with a database service",
                        25,
                        &["services:", "postgres", "depends_on"],
                    ),
                    c(
                        "health",
                        "Health check or readiness",
                        20,
                        &["healthcheck", "pg_isready", "condition"],
                    ),
                    c(
                        "security",
                        "Non-root user / no secrets in image",
                        25,
                        &["user ", "nonroot", "env", "secret"],
                    ),
                ],
            ),
        ),
    ])
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_sum_levels() {
        assert_eq!(estimate_hours(Level::NONE, Level::BASIC), 10);
        assert_eq!(estimate_hours(Level::BASIC, Level::INTERMEDIATE), 10);
        assert_eq!(estimate_hours(Level::EXPERT, Level::EXPERT), 1);
    }

    #[test]
    fn curated_rubrics_weigh_100() {
        for (id, a) in CURATED.iter() {
            assert_eq!(
                a.rubric.iter().map(|c| c.weight).sum::<i32>(),
                100,
                "skill {id}"
            );
        }
    }
}
