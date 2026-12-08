# Agent session logs

Scrubbed transcripts of the coding-agent work behind SkillPilot AI: GitHub Copilot agent mode (Copilot SDK in VS Code), driven by Claude models.

| File | What it covers |
|---|---|
| [session-02-rust-migration.md](session-02-rust-migration.md) | Everything in this repository: the source audit of the Go build, the crate layout and every port milestone (core, LLM layer, agent, auth and AI settings, web layer, Docker and CI, docs), switching the live deployment to the Rust image, the light-theme dropdown fixes, the multi-lesson Learning Library tutorials (D9), server-side syntax highlighting and reader fixes (D10), and this documentation pass. Failed builds and test fixes are left in. |
| [session-01-go-build.md](session-01-go-build.md) | The original Go build ([DeepLinkCode/Skill-Pilot-AI-GO](https://github.com/DeepLinkCode/Skill-Pilot-AI-GO)) that served as the functional specification for the port. Kept for context; no Go code is part of this repository. |

**How they were produced:** `python scripts/export-agent-log.py <events.jsonl> .env <out.md> [since-timestamp]` reads the agent's event log and writes Markdown.

- **Replaced with placeholders:** absolute paths, emails, account and object IDs, IP addresses, long hashes, every secret value from `.env`, token-like strings (API keys, JWTs), the local user and machine names, text typed into password and API-key fields, and any extra literals passed in the `SCRUB_EXTRA` environment variable (comma-separated, never stored in the repo).
- **Omitted:** tool *results* and images, because they can echo files or environment variables. Tool arguments are shortened.
- **Not edited:** nothing else. Mistakes, dead ends and corrections are left in on purpose.

**How the agent was steered:** [AGENTS.md](../AGENTS.md) gives the hard rules, [CLAUDE.md](../CLAUDE.md) and [.claude/](../.claude/) hold the Claude Code configuration (task commands, a review subagent, permissions), and the decisions with the agent's role in each are in [.worklog/README.md](../.worklog/README.md).
