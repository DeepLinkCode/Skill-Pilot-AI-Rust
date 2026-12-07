# CLAUDE.md

Read [AGENTS.md](AGENTS.md) before changing code; it is the single source of rules for every coding agent.

Quick reference:

- Rust only (axum + maud + sqlx + HTMX + plain CSS). JS only in `static/js/app.js`. Strict CSP: no inline scripts or styles.
- Deterministic core first: the LLM never computes gaps, picks the user ID, runs SQL or completes a step without a passing evaluation.
- Fallback output is always labelled. Keys and tokens are never logged or rendered.
- Before finishing: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, `cargo run --bin agenteval`.
- Log material decisions in `.worklog/README.md` (next free `Dn`) and add a `Decision: Dn` trailer to the commit.

Reusable task prompts live in [.claude/commands](.claude/commands/); the review subagent is in [.claude/agents](.claude/agents/).
