# AGENTS.md: instructions for coding agents working on SkillPilot AI (Rust)

## Product

SkillPilot AI is an adaptive developer-learning app: Skill DNA profile → deterministic gap analysis on the skill graph →
dependency-ordered roadmap → progress tracking with versioned replanning → a bounded tool-calling AI mentor.
All five hackathon capabilities (see `docs/CHALLENGE.md`) must keep working **with no LLM configured**.

This repository is the Rust rewrite of the original Go build ([DeepLinkCode/Skill-Pilot-AI-GO](https://github.com/DeepLinkCode/Skill-Pilot-AI-GO)),
made because the hackathon developer dashboard assigns this account Rust. The Go implementation was the functional source of truth;
no Go code is part of this repository. Features added after the port (tutorials, syntax highlighting) exist only here.

## Hard constraints

- **Rust only** for application code. Web = axum + maud (server-rendered HTML) + HTMX + plain CSS.
  JS is limited to `static/js/app.js` (plus the vendored `htmx.min.js`). No SPA frameworks, no Node build step.
- The CSP is `script-src 'self'; style-src 'self'`: no inline scripts, inline styles or `hx-on`.
- `skills.json` is the official taxonomy. Do not edit it. Additions go in `seeds/taxonomy.json` (IDs ≥ 10000).
- `parent_id` is a taxonomy category, **not** a prerequisite. Prerequisites live only in `seeds/taxonomy.json`.
- The LLM never computes gaps, never runs SQL, never picks the user ID, and never marks a step complete without a passing evaluation.
- Never label fallback/heuristic output as AI. Every reply, evaluation and guide stores its `mode`/`source`.

## Layout

- `src/skills.rs`, `src/gaps.rs`, `src/roadmap/{content,plan}.rs` are pure (no I/O) and unit-tested.
- Stores (`profile`, `goals`, `roadmap::service`, `assignments`, `auth`, `aisettings`, `library`, `export`) take `user_id`
  first and filter by it; foreign rows return `AppError::NotFound`.
- Domain modules never import `crate::web`. The user ID only ever comes from the server-side session.
- Multi-row writes use one `sqlx` transaction. SQL is always parameterised; never build SQL from input.
- New mentor tools: add a typed `Deserialize` input with `#[serde(deny_unknown_fields)]` and a `validate()`, register it in
  `src/agent/tools.rs` with a strict JSON schema, and add tests. Tools that discard visible progress need approval (`agent_actions`).
- LLM calls, provider attempts and tools record `llm::Trace` spans (names, timings, error kinds only) and report progress
  lines for streaming. Never put prompts, keys or raw provider output in either.
- Provider API keys are AES-256-GCM encrypted with row-bound AAD (`src/aisettings.rs`); never return, render or log them.
- Every new failure mode goes into `llm::simulate` (Settings → Failure lab) and an `agenteval` scenario.
- Code is highlighted on the server with `views::highlight` (syntect + two-face, `hl-*` classes, colours in `--hl-*`
  CSS variables). Never add a client-side highlighter; keep the highlighted `textContent` identical to the source.
- Tutorials (`src/tutorials`) are researched only from `seeds/resources.json` URLs (https, cached in `source_pages`).
  Model output passes `parse_outline`/`parse_lesson` (links limited to citations) and the copy check before it is saved;
  a lesson is shown only when its status is `ready`. Quiz answers are graded on the server and never rendered before submission.

## Conventions

- `cargo fmt`, `cargo clippy --all-targets -- -D warnings` clean.
- Errors carry context; user-facing messages come from `web::respond::status_for` / `llm::user_message`.
- Production config fails at startup rather than falling back to insecure defaults (`config::Config::from_env`).
- Migrations are forward-only, numbered `NNN_name.sql`, embedded with `sqlx::migrate!`.

## Testing

```
docker compose up -d db
cargo test                         # DB tests skip unless Postgres is reachable; REQUIRE_DB=1 makes them fail instead
cargo clippy --all-targets -- -D warnings
cargo run --bin agenteval          # scripted adversarial scorecard; no API key needed
```

Add tests for every behaviour change: unit tests for pure logic, `tests/` integration tests against a scratch database,
and `llm::Scripted` for agent flows. Do not claim tests passed unless they ran.

## Worklog and git (hackathon rules)

- Material decisions go in `.worklog/README.md` using the official template: sequential IDs `D1, D2…`, never reused or reordered.
- Log a decision in the same commit as its first implementation, or earlier; tag commits with `Decision: Dn` trailers.
- Real author identity and real timestamps only. Never squash, rebase, amend published commits or force-push.
- Stage only relevant files. Never commit `.env` or secrets. Verify links with `scripts/verify-worklog.ps1`.
- Session logs: `python scripts/export-agent-log.py <events.jsonl> .env .agent-logs/<name>.md`, then scan for secrets.
