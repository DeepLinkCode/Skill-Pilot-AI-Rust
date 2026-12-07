# Agent session logs

Scrubbed transcripts of the coding-agent work behind SkillPilot AI: GitHub Copilot agent mode (Copilot SDK in VS Code), driven by Claude models.

| File | What it covers |
|---|---|
| [session-02-rust-migration.md](session-02-rust-migration.md) | The Rust rewrite in this repository: the source audit of the Go build, the crate layout and every milestone (core, LLM layer, agent, auth and AI settings, web layer, Docker and CI, docs), including the failed builds and test fixes along the way. |
| [session-01-go-build.md](session-01-go-build.md) | The earlier Go build of the same product that served as the functional specification for the port (kept for context; it is not part of this submission's code). |

**How they were produced:** `python scripts/export-agent-log.py <events.jsonl> .env <out.md> [since-timestamp]` reads the agent's event log and writes Markdown.

- **Replaced with placeholders:** absolute paths, emails, account and object IDs, IP addresses, long hashes, every secret value from `.env`, token-like strings (API keys, JWTs), and the local user and machine names.
- **Omitted:** tool *results* and images, because they can echo files or environment variables. Tool arguments are shortened.
- **Not edited:** nothing else. Mistakes, dead ends and corrections are left in on purpose.

**How the agent was steered:** [AGENTS.md](../AGENTS.md) gives the hard rules, [CLAUDE.md](../CLAUDE.md) and [.claude/](../.claude/) hold the Claude Code configuration (task commands, a review subagent, permissions), and the decisions with the agent's role in each are in [.worklog/README.md](../.worklog/README.md).
