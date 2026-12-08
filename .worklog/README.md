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
- **Options / choice / why / agent:** (a) Leptos/Yew SPA plus an API; (b) Loco/Rocket full-stack framework; (c) **chosen**: one crate with axum, sqlx (runtime queries, embedded migrations), maud templates and the existing HTMX/CSS/JS assets. maud is compile-time checked like Templ, so the CSP-strict, no-build-step UI ports one component at a time; sqlx keeps the SQL identical to the Go version. Trade-off: no compile-time SQL checking, which would need a live DB or an offline cache in CI. The agent audited every Go package and checked current crate versions; I chose the stack. Commits: `c9954a4`

### D2. Port the deterministic core first, pure and unit-tested, on the same schema

- **When / area / context:** day 1 · domain logic, data. Gaps, ordering, replanning and the state machine carry the five capabilities; their behaviour had to match the Go build exactly.
- **Options / choice / why / agent:** (a) redesign the model idiomatically from scratch; (b) port handlers first and fill in logic later; (c) **chosen**: copy the 12 SQL migrations and seed files unchanged, then port `skills`, `gaps` and `roadmap::{content,plan}` as I/O-free modules with the Go test cases, before any HTTP code. Same data, so both builds can be compared side by side; trade-off: some Go-isms in the schema remain. The agent translated the algorithms (Kahn topological sort with deterministic tie-breaks, colouring DFS for cycles, carry-over rules) and their tests. Commits: `c9954a4`

### D3. LLM layer: one async `Provider` trait, task-local trace and progress, raw JSON tool arguments

- **When / area / context:** day 1 · agent, LLM. The Go build passed traces and progress callbacks through `context.Context` and kept tool arguments as raw JSON so Gemini thought signatures could be echoed back unchanged.
- **Options / choice / why / agent:** (a) a provider SDK crate per vendor; (b) pass trace and progress handles as arguments everywhere; (c) **chosen**: an `async_trait` `Provider` with OpenAI-compatible and Anthropic adapters over one shared `reqwest` client, a cross-provider `Chain`, the failure-lab simulator and a `Scripted` test provider; tool arguments and provider data are `Box<RawValue>`; trace spans and progress lines travel in `tokio::task_local!` scopes, so adapters record attempts without new parameters. Trade-off: task-locals are invisible in signatures, so tests cover the scoping. The agent wrote the adapters and in-process axum test servers for retries, classification, fallback models, timeouts and key hiding; one bug it found itself: Anthropic needs `input` to be an object, not a JSON string. Commits: `f40500c`

### D4. Typed mentor tools as serde structs with `deny_unknown_fields`, a bounded loop and a labelled fallback

- **When / area / context:** day 2 · agent. The Go mentor's safety came from generic `newTool[In, Out]` with strict decoding, ownership checks in the services, approvals for destructive calls and a fallback that never re-runs executed tools. Rust has no runtime reflection, so the registry had to be rebuilt.
- **Options / choice / why / agent:** (a) a JSON-schema crate deriving schemas from types; (b) a trait object per tool; (c) **chosen**: one `tool::<In, Out>()` constructor taking an async fn, where `In: Deserialize + Input` with `#[serde(deny_unknown_fields)]` and a `validate()`; hand-written strict schemas (identical to Go); `confirm_when` attaches a proposal check; `Mentor::respond` keeps the 4-call budget, the time budget via `tokio::time::timeout`, and the same intent fallback. Explicit schemas keep the model-facing contract stable; trade-off: schema and struct must be kept in sync by tests. The agent ported the 18 adversarial scenarios into `src/agenteval.rs` (18/18 on first run) and wrote DB-backed tests for approval single-use, foreign IDs and fallback labels. Commits: `332d76b`, `85323cb`

### D5. Auth and secrets with RustCrypto and a small hand-written OIDC client

- **When / area / context:** day 2 · security. Needed Auth0 Authorization Code + PKCE with nonce, keyed session-token hashes, share-link HMACs and AES-GCM provider keys, matching the Go behaviour so the same `.env` works.
- **Options / choice / why / agent:** (a) the `openidconnect` crate (large type surface, its own HTTP stack); (b) a session middleware crate with signed cookies; (c) **chosen**: discovery + JWKS + code exchange over the shared `reqwest` client, ID-token checks with `jsonwebtoken` (signature, issuer, audience, expiry, then nonce), HMAC-SHA256 token hashes in Postgres, and `aes-gcm` + `hkdf` with row-bound AAD for API keys. Around 200 lines that are easy to audit and test (RFC 7636 PKCE vector, keyed-hash test, single-use flows, race-safe identity link); trade-off: we own the protocol code. The agent wrote it; I kept the Go rule that identities match only by (issuer, subject), never email. Commits: `85323cb`

### D6. Web layer: axum + maud, same HTMX/CSS/JS assets, embedded in the binary

- **When / area / context:** day 2 · interface, security. Every Go page, fragment and header had to be reproduced so the strict CSP, HTMX swaps, SSE streaming and the existing `app.js`/`app.css` keep working unchanged.
- **Options / choice / why / agent:** (a) askama (Jinja-like templates in files); (b) tera at runtime; (c) **chosen**: maud macros (compile-time checked, auto-escaped, no template files), `axum` routers grouped by budget (20 s pages, LLM routes with a longer timeout and a per-user token bucket), hand-written middleware for trusted-proxy resolution, Sec-Fetch/Origin CSRF checks, production origin redirect + HSTS, security headers, and `include_bytes!` for static assets with a content-hash version. The SSE mentor stream runs the turn in a task and forwards task-local progress lines through a channel. Trade-off: maud markup is Rust code, so designers can't edit it as HTML. The agent ported every Templ component and wrote `tower::oneshot` HTTP tests (journey, CSP/no inline style on every page, CSRF, foreign IDs, revoked sessions); I verified the pages, live Omniroute tool calling and the failure lab in the browser. Commits: `e22bd30`

### D7. Distroless container, side by side with the Go build, and a Rust CI pipeline

- **When / area / context:** day 2 · tooling, deployment. The Go container already serves the public URL on :8080; the Rust build had to run and be verified without disturbing it, against the same PostgreSQL server.
- **Options / choice / why / agent:** (a) replace the Go container straight away; (b) a separate Postgres for Rust; (c) **chosen**: a two-stage build (`rust:1.95-slim` with a cached dependency layer → `distroless/cc-debian12:nonroot`, 54 MB, read-only root, no capabilities, `skillpilot healthcheck` as HEALTHCHECK) on port 8081 with its own `skillpilot_rs` database in the existing server; compose takes `APP_PORT`/`DB_NAME` so the same file serves both setups. CI runs `cargo fmt --check`, clippy with `-D warnings`, the test suite against a Postgres service, the scorecard, the worklog check and an image build. Trade-off: the public URL still points at the Go build until the proxy is switched. The agent wrote the files and verified health, restart persistence and the hardened flags locally. Commits: `45797db`

### D8. Honest README and scrubbed logs for the port

- **When / area / context:** day 2 · documentation, agent setup. The README had to keep the Go version's sections and coverage but describe only what the Rust code actually does; the agent logs had to cover this repository's work without leaking keys, paths or emails.
- **Options / choice / why / agent:** (a) copy the Go README and search-and-replace the stack names; (b) a short new README; (c) **chosen**: the same structure (capabilities, configuration, auth, deployment, security, architecture, agent design, failure handling, testing, limitations), rewritten against the Rust modules, commands and test counts, with new limitations stated plainly (the Auth0 flow has no fake-IdP end-to-end test yet, SQL is checked at runtime, and the public URL ran the Go build during the port). The exporter gained a `since` filter and hash/path rules, so the migration part of the session is exported alone and scanned for keys, emails, local paths and IPs. The agent drafted both; I checked every claim against a test or a browser run. Commits: `c657045`

### D9. Learning Library tutorials: researched, multi-lesson, saved and shared per milestone

- **When / area / context:** day 3 · Learning Library, LLM, storage. A one-page study guide was too thin to learn a skill from; learners needed a full course per milestone (chapters, lessons, code, exercises, quizzes, progress) without the model inventing links or copying its sources.
- **Options / choice / why / agent:** (a) one large LLM call per tutorial; (b) generate lessons on demand when opened; (c) **chosen**: a background job that reads only the curated reference pages (`seeds/resources.json`, cached in `source_pages`), plans an outline, then writes and validates lessons one by one, saving each as it passes so reading can start early. Tutorials are keyed by skill and level span and shared; progress, visits and quiz scores are per user. Every lesson is validated server-side (structure, minimum length, quiz answers in range), links are limited to the cited references, and lessons that repeat 8-word runs from a source in more than `MAX_COPIED_PCT`% of sentences are rejected and retried once. Two provider failures in a row stop the job; failed lessons are retryable and never shown as finished. With no AI, a labelled reading path is built from the references. Quizzes are graded on the server. LLM requests gained a per-request timeout for long-form output. Covered by unit tests, `tests/tutorials.rs` (scripted provider, local page server, HTTP journey) and the `tutorial-output-guards` agenteval scenario; checked in the browser with a real provider, in light and dark themes and on a narrow screen. The agent wrote the code; I reviewed the guards and the fallback labelling.

### D10. Server-side syntax highlighting with syntect; reader layout and nav fixes

- **When / area / context:** day 3 · UI, Learning Library, roadmap submissions. Tutorial code and submitted solutions were plain monochrome text, the lesson column was capped at 860 px and left a wide empty band on large screens, and the sidebar lost its Learning Library highlight after boosted navigation to `/library/{id}/lessons/{n}`.
- **Options / choice / why / agent:** (a) ft-syntax-highlight: pure CSS, but every token must be hand-tagged in the markup, so it cannot highlight AI-written or user-submitted code; (b) a client-side highlighter (highlight.js, Prism): adds a second JS file and a third-party script, against the "JS only in `app.js`" rule; (c) tree-sitter: accurate but one grammar crate per language and a C toolchain in the Docker build; (d) **chosen**: `syntect` (pure-Rust `fancy-regex` backend) with `two-face` for the TypeScript grammar, rendered on the server into `<span class="hl-…">` with escaped text. It covers Go, Rust, JavaScript, TypeScript, SQL, Bash and JSON (plus Python, YAML, TOML, HTML, CSS, Dockerfile, PHP), needs no JavaScript, is CSP-safe, and colours come from `--hl-*` CSS variables using `light-dark()`, so both themes work. Unknown languages, blocks over 40 KB and tokeniser errors fall back to plain escaped text with identical `textContent`, so Copy still copies the exact code. Grammars load on a background thread at startup. Used in lesson code blocks, fenced Markdown with a language tag, and the submitted-solution view (fences use their tag; unfenced code uses the milestone's skill). The textarea stays a plain textarea, so editing and submission are unchanged. Root cause of the nav bug: `syncNav()` in `app.js` matched the URL exactly; it now treats each link as owning its path prefix. The lesson card fills the reader column and code blocks grow to `min(78vh, 900px)`. Covered by `highlight.rs` unit tests (all seven languages, escaping, fallback, verbatim text); checked on the live site in light and dark themes. The agent compared the options and wrote the code; I chose the server-side approach.

## Anything else

The Rust repository was started after the Go build was finished, so its history covers fewer days than the five-day window; commit timestamps are the real ones.

Project history: SkillPilot AI was first built in Go ([DeepLinkCode/Skill-Pilot-AI-GO](https://github.com/DeepLinkCode/Skill-Pilot-AI-GO), with its own worklog) and then reimplemented in Rust here, because the hackathon developer dashboard assigns this account Rust. D1–D8 cover the port; D9–D10 are Rust-only features added afterwards.
