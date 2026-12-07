# Work log

Record the decisions that shaped your solution, and why you made them. Pick real choices you had to weigh, not every small step. Judges and reviewers read this alongside your code, demo and agent files.

Keep it short: a few lines per field is enough. Don't put your name or other personal details in this file.

## Linking decisions to your git history

Every decision must be traceable in your commits. Follow these three rules:

1. **Give each decision an ID**: `D1`, `D2`, `D3`, and so on, in the order you make them.
2. **Log it when you make it.** Add the entry to this file in the same commit as the first code that carries the decision out, or in an earlier commit. Don't write the log at the end.
3. **Tag every commit that carries the decision out** with a trailer on the last line of the commit message:

   ```
   Add retry wrapper for outbound HTTP calls

   Decision: D4
   ```

   A commit that carries out more than one decision gets one trailer line per decision.

Don't squash, rebase or force-push your history, because that removes the link between this log and your code.

Check your links before you submit:

```
git log --grep="Decision: D4" --oneline
git log --oneline -- .worklog/README.md
```

The first command should list the commits for that decision. The second should show this file growing over the five days, not appearing in one commit at the end.

## About your build

| | |
|---|---|
| Stack you built in | Rust (axum, sqlx, maud, HTMX, PostgreSQL) |
| Interface (API, CLI, UI, other) | Server-rendered web UI (maud + HTMX) plus a small JSON API (`/api/v1/*`); Auth0 sign-in |
| Coding agent(s) and model(s) | GitHub Copilot agent mode (Copilot SDK in VS Code), Claude models |
| LLM used in the agent feature | Any OpenAI-compatible or Anthropic model chosen in Settings (cross-provider fallback chain); a labelled deterministic fallback when none works |
| Extensions built, if any | Learning Library; Failure lab; adversarial agent eval suite; approvals for destructive agent actions; per-turn trace timeline; live progress streaming (SSE); CV / go.mod / package.json import; SVG skill radar; Markdown and iCalendar export; share links; admin-managed AI providers with encrypted keys |

## Decisions

### D1. Rewrite the Go build in Rust as a modular monolith: axum + sqlx + maud + HTMX

- **When / area / context:** day 1 · architecture. The first build was in Go, which is not an eligible stack for this account (Rust or Elixir). It had to be rebuilt in Rust with the same features, UI and data model, and no Go at runtime.
- **Options / choice / why / agent:** (a) Leptos/Yew SPA plus an API; (b) Loco/Rocket full-stack framework; (c) **chosen**: one crate with axum, sqlx (runtime queries, embedded migrations), maud templates and the existing HTMX/CSS/JS assets. maud is compile-time checked like Templ, so the CSP-strict, no-build-step UI ports one component at a time; sqlx keeps the SQL identical to the Go version. Trade-off: no compile-time SQL checking, which would need a live DB or an offline cache in CI. The agent audited every Go package and checked current crate versions; I chose the stack.

### D2. Port the deterministic core first, pure and unit-tested, on the same schema

- **When / area / context:** day 1 · domain logic, data. Gaps, ordering, replanning and the state machine carry the five capabilities; their behaviour had to match the Go build exactly.
- **Options / choice / why / agent:** (a) redesign the model idiomatically from scratch; (b) port handlers first and fill in logic later; (c) **chosen**: copy the 12 SQL migrations and seed files unchanged, then port `skills`, `gaps` and `roadmap::{content,plan}` as I/O-free modules with the Go test cases, before any HTTP code. Same data, so both builds can be compared side by side; trade-off: some Go-isms in the schema remain. The agent translated the algorithms (Kahn topological sort with deterministic tie-breaks, colouring DFS for cycles, carry-over rules) and their tests.

## Anything else

The Rust repository was started after the Go build was finished, so its history covers fewer days than the five-day window; commit timestamps are the real ones.
