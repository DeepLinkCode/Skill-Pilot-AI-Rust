# SkillPilot AI

**Your skills. Your next level. An AI that gets you there.**

SkillPilot is a full-stack **Rust** web app for the Proxify *Go Beyond Your Stack* hackathon (stack: **Rust**).
It maps a developer's skills onto the official skill graph, works out the gaps to a target role or project,
builds a learning roadmap ordered by dependencies, tracks progress, and adapts it all through a tool-calling AI mentor.
It still works when no LLM is available.

> Challenge brief: [docs/CHALLENGE.md](docs/CHALLENGE.md) · Decision log: [.worklog/README.md](.worklog/README.md) · Agent instructions: [AGENTS.md](AGENTS.md) · [CLAUDE.md](CLAUDE.md)

## Project history: Go first, then Rust

SkillPilot AI was first built in **Go** (Templ + HTMX + PostgreSQL): [DeepLinkCode/Skill-Pilot-AI-GO](https://github.com/DeepLinkCode/Skill-Pilot-AI-GO) (private repository).
The hackathon developer dashboard assigns this account a different stack (Rust or Elixir; Go is not eligible), so the product was then **reimplemented in Rust** in this repository, which is the submission.

1. **Go build:** all five capabilities and the extensions, with its own worklog, tests and session log. It is not part of this submission and no Go code runs here.
2. **Rust port** (D1–D8 in the [worklog](.worklog/README.md)): the Go build was the functional specification. The 12 SQL migrations and seed files were copied unchanged; every module, page, rule and test was ported to idiomatic Rust (axum, sqlx, maud). The Rust image ran side by side on port 8081 until it was verified, then replaced the Go container at the public URL.
3. **Rust-only work since the port** (D9–D10): full multi-lesson tutorials in the Learning Library (migration `013_tutorials.sql`), server-side syntax highlighting, and UI fixes.

The session logs for both builds are in [.agent-logs](.agent-logs/).

## The five capabilities

| Capability | Where | How |
|---|---|---|
| **Skill profile** | *My Skills* | Profile, years of experience, learning preferences, skills with level 1–5 and years. Shows whether a level is self-reported or accepted from a milestone. **Import** from a CV, go.mod or package.json: deterministic matching with evidence, confirmed before saving. |
| **Gap analysis** | *Skill Intelligence* | Pure Rust `gaps::analyze` over the skill graph: met / below target / missing, plus **implied prerequisite** gaps. Adding, removing or retargeting a requirement recalculates immediately. Includes an SVG **skill radar** and a dependency map by stage. |
| **Learning path** | *Learning Roadmap* | Topological ordering on curated prerequisites. Each step has objectives, estimated hours, a rubric assignment and completion criteria. Steps can be reordered (prerequisite order is enforced). Export to **Markdown** or **iCalendar** (paced by weekly hours), or share a revocable **read-only link**. |
| **Progress check** | *Roadmap*, *Progress*, *Overview* | State machine (not started / in progress / completed / blocked / skipped) with prerequisite gating, a "next step" recommendation and an event log. Changing the goal creates a **new roadmap version**: completed work is carried over, and the app shows what was kept, added, dropped and preserved. |
| **Agent feature** | *AI Mentor* | One bounded tool-calling agent with 7 typed Rust tools. It writes coding challenges, evaluates pasted code against rubrics, updates progress and replans. It **streams its real progress** (SSE), shows a **timeline** of every model call, retry and tool, and asks for **approval** before replanning or resetting steps. On LLM failure you get a clearly labelled deterministic fallback, and the **Failure lab** reproduces six failure modes on demand. |

### Beyond the brief

| | |
|---|---|
| **Failure lab** | *Settings*: provider down, timeout, 429, bad key, invalid output, or a drop mid-loop after a real tool call. Each runs the real error path. |
| **Learning Library** | *Learning Library*: for every milestone, curated, link-checked tutorials, docs and practice (`seeds/resources.json`, 80 links across 29 skills), plus a full **tutorial** per milestone: 3–5 chapters and 6–10 lessons from fundamentals to the target level, each with step-by-step sections, code examples with explanations, use cases, pitfalls, best practices, a hands-on exercise, a server-graded quiz and per-lesson sources. Lessons are researched from the curated pages only (fetched and cached), written in original wording, and rejected if more than a set share of sentences repeats a source verbatim. Lessons are written in the background and can be read as soon as each one validates; per-user progress, quiz scores and "continue where you left off" are saved. With no AI, the tutorial is a reading path assembled from the references and labelled "Reading path (no AI)". |
| **AI providers** | *Settings → AI providers* (admins in `ADMIN_ACCOUNTS`): add any OpenAI-compatible endpoint or the native **Anthropic** Messages API, **fetch its models**, test one, and build a chain of up to 5 models across providers; outages, 429s and rejected keys fall through to the next provider. API keys are stored **AES-256-GCM encrypted** (HKDF from `SETTINGS_ENCRYPTION_KEY` or `SESSION_SECRET`, bound to the row) and only their last four characters are ever shown. Without a saved chain the `LLM_*` env settings apply. |
| **Agent eval suite** | `cargo run --bin agenteval`: 19 scripted adversarial scenarios (prompt injection, foreign IDs, smuggled `user_id`, unknown tools, floods, loops, tutorial output guards, every failure mode). Keyless and deterministic; see [docs/AGENT_EVAL.md](docs/AGENT_EVAL.md). |
| **Human in the loop** | Replans, skips and resets proposed by the model wait for *Approve*; approval runs the same validated tool once. |
| **Observability** | A per-turn trace (model, attempt, fallback model, tool, fallback) is stored with each run and drawn as an SVG timeline. |
| **Quality gate** | CI runs `cargo fmt --check`, `clippy -D warnings`, the PostgreSQL-backed test suite, the scorecard, the worklog check and an image build. |
| **Agentic practice** | [AGENTS.md](AGENTS.md), [CLAUDE.md](CLAUDE.md), [.claude/](.claude/) (commands, a review subagent, permissions) and scrubbed session logs in [.agent-logs](.agent-logs/). |

## Quick start

Requirements: Rust 1.85+ (built with 1.95) and Docker.

```bash
docker compose up -d db          # PostgreSQL 17 on localhost:5433
cargo run                        # http://localhost:8080
```

With no `AUTH0_DOMAIN` set, the app runs in **local development sign-in** mode. Open <http://localhost:8080/login> and click **Open the demo profile**. Migrations (embedded with `sqlx::migrate!`), the taxonomy import and goal templates run automatically at startup. With Auth0 configured, every page needs a real sign-in (see [Authentication](#authentication-auth0)).

Run everything in Docker instead:

```bash
docker compose --profile app up --build    # app on :8080 (APP_PORT), db on :5433
```

### Configuration

Copy `.env.example` to `.env` (it is git-ignored and never baked into the image). Variables already set in the environment take precedence.

| Variable | Default | Meaning |
|---|---|---|
| `APP_ENV` | `development` | `production` enforces Auth0, an https `APP_BASE_URL`, a 32+ char `SESSION_SECRET` and Secure cookies, or startup fails |
| `APP_BASE_URL` | `http://localhost:8080` | Canonical origin (no path); default for redirects and the OAuth callback |
| `APP_ALLOWED_ORIGINS` | empty | Extra origins that may serve the same instance |
| `TRUSTED_PROXIES` | empty | IPs/CIDRs whose `X-Forwarded-Proto/-For/-Host` are honoured; everyone else's are ignored |
| `DATABASE_URL` | `postgres://skillpilot:skillpilot@localhost:5433/skillpilot?sslmode=disable` | PostgreSQL (compose sets it for the container) |
| `POSTGRES_PASSWORD` / `DB_NAME` / `APP_PORT` | `skillpilot` / `skillpilot` / `8080` | docker-compose database password, app database name and published port |
| `HTTP_ADDR` | `:8080` | Listen address |
| `SESSION_SECRET` | random per start (dev only) | Keys session-token hashes |
| `SESSION_IDLE_HOURS` / `SESSION_MAX_HOURS` | `24` / `168` | Sliding idle timeout and absolute lifetime |
| `AUTH0_DOMAIN` / `AUTH0_CLIENT_ID` / `AUTH0_CLIENT_SECRET` | empty | Auth0 Regular Web Application; empty domain = local sign-in (dev only) |
| `AUTH0_CALLBACK_URL` / `AUTH0_LOGOUT_URL` | `/callback` / `/` | Must be on an allowed origin; only the path is reused for the other origins |
| `AUTH0_SCOPES` | `openid profile email` | Must include `openid` |
| `AUTH0_COOKIE_SECURE` / `AUTH0_COOKIE_SAME_SITE` | `true` in production / `lax` | Cookies are always HttpOnly |
| `DEMO_ACCOUNTS` | empty | Auth0 users (verified email or `auth0\|id`) that receive the synthetic demo profile |
| `ADMIN_ACCOUNTS` | empty | Users allowed to manage AI providers (everyone in local development) |
| `SETTINGS_ENCRYPTION_KEY` | `SESSION_SECRET` | Encrypts stored provider API keys (32+ chars when set) |
| `RATE_LIMIT_LOGIN_PER_MINUTE` / `RATE_LIMIT_LLM_PER_MINUTE` | `20` / `12` | Sign-in starts per IP; mentor/evaluation calls per user |
| `LOG_LEVEL` | `debug` (dev) / `info` (prod) | Logs are JSON in production (`tracing-subscriber`) |
| `LLM_PROVIDER` | `none` | `none` (deterministic fallback) or `openai-compatible` |
| `LLM_BASE_URL` / `LLM_MODEL` / `LLM_API_KEY` | — | Any OpenAI-compatible `/chat/completions` endpoint with tool calling |
| `LLM_FALLBACK_MODELS` | empty | Up to 3 models on the same endpoint, tried when the primary is overloaded or unreachable |
| `LLM_TIMEOUT_SECONDS` | `30` | Per-attempt timeout |
| `LLM_MAX_RETRIES` | `2` | Retries for timeouts, 429 and 5xx only |
| `AGENT_MAX_TOOL_CALLS` | `4` | Tool executions allowed per mentor message |

Example with a local Ollama: `LLM_PROVIDER=openai-compatible LLM_BASE_URL=http://localhost:11434/v1 LLM_MODEL=llama3.1`.

### Authentication (Auth0)

Create a **Regular Web Application** in Auth0 and register every origin that serves the app (Allowed Callback URLs, Allowed Logout URLs and Allowed Web Origins).

Flow: `POST /login` → Universal Login (Authorization Code + PKCE S256, `state` and `nonce`) → `GET /callback`. The code is exchanged on the server; the ID token's signature (JWKS), issuer, audience, expiry and nonce are verified with `jsonwebtoken`. A server-side session is then created; only an opaque random token reaches the browser (HttpOnly, SameSite=Lax, Secure in production), and only its HMAC-SHA256 is stored. `POST /logout` revokes the session and ends the Auth0 session through `/v2/logout`. Accounts map to profiles by the stable `(iss, sub)` pair, never by email. Avatars use the Google/GitHub picture, else Gravatar for a verified email, else initials.

**Demo account:** list a verified email (or `auth0|…` ID) in `DEMO_ACCOUNTS`; on first sign-in it receives the synthetic Alex Rivera profile. *Settings → Reset demo profile* links a fresh copy and archives the old one.

### Themes

Light, Dark and System (the default) are available from the sidebar, Settings and the sign-in page. The choice is stored per account and rendered as `<html data-theme>`; every colour is a CSS `light-dark()` token, so there is no flash and no inline script.

## Production deployment (Docker)

```bash
cp .env.example .env    # set APP_ENV=production, APP_BASE_URL, SESSION_SECRET, AUTH0_*, POSTGRES_PASSWORD, TRUSTED_PROXIES
docker compose --profile app up -d --build
docker compose ps                          # app and db report (healthy)
docker compose logs -f app                 # structured JSON logs
```

- The image is multi-stage: `rust:1.95-slim` builds a release binary (dependencies cached in their own layer), which runs on `gcr.io/distroless/cc-debian12:nonroot` (UID 65532, no shell; about 54 MB). In compose the root filesystem is read-only, all capabilities are dropped and `no-new-privileges` is set.
- `HEALTHCHECK` runs `/skillpilot healthcheck` against `/healthz`, which reports only `status` and `database`.
- Graceful shutdown on SIGTERM/Ctrl-C. All state lives in PostgreSQL; the app container is stateless and the CSS/JS/HTMX assets are embedded in the binary.
- **Behind a reverse proxy:** terminate TLS at the proxy, forward `Host`, `X-Forwarded-Proto` and `X-Forwarded-For`, and add the proxy's address to `TRUSTED_PROXIES`. In production, requests on an origin that is not allowed are redirected to `APP_BASE_URL`, and HTTPS responses carry HSTS. `X-Accel-Buffering: no` is sent on the mentor stream so nginx does not buffer it.

### Security notes

- Every page and API route except `/login`, `/callback`, `/healthz`, `/share/{token}` and static files needs a valid server-side session. The API answers 401 and pages redirect to `/login?next=…`; `next` accepts only same-site paths.
- The user ID only ever comes from the session; stores filter every query by it, so changing an ID in a URL returns 404.
- CSRF: state-changing requests must come from an allowed origin (`Origin` / `Sec-Fetch-Site`), plus SameSite cookies. XSS: maud escapes everything and the CSP is `script-src 'self'; style-src 'self'; form-action 'self' https:`; LLM Markdown is rendered by an allow-list renderer that only emits https links; code is highlighted on the server (syntect) from escaped text, so no client highlighter runs.
- Tokens, codes, cookies, API keys and prompts are never logged, traced or returned. Auth errors show fixed messages.

## Architecture

```
src/
  main.rs            config → pool → migrations → reference data → axum server (+ `healthcheck` subcommand)
  bin/agenteval.rs   scripted adversarial scorecard
  config.rs          env parsing + validation (fails fast on insecure production config)
  db.rs, testdb.rs   sqlx pool, embedded migrations, scratch databases for tests
  skills.rs          validated Graph (parents ≠ prerequisites), import, deterministic topological order
  gaps.rs            pure deterministic gap analysis
  roadmap/           content (rubrics), plan (Plan/Replan, state machine; pure), service (versioned persistence)
  profile.rs, goals.rs   Skill DNA store and goal templates → user-owned goals (owner-scoped)
  assignments.rs     rubric evaluation: validated LLM JSON or keyword heuristic, lineage across versions
  llm/               Provider trait, OpenAI-compatible + Anthropic adapters, Chain, model listing, simulate, scripted, trace
  aisettings.rs      admin-managed providers and model chain, AES-256-GCM API keys
  agent/             typed tool registry, bounded mentor loop, intent fallback, approvals, traces
  agenteval.rs       the 19 scenarios
  library.rs         curated references per skill (+ legacy cached study guides)
  tutorials/         source-page research, outline/lesson validation, copy check, background job, progress
  skillimport.rs, export.rs   CV/go.mod/package.json matching · Markdown/iCalendar export and share links
  auth/              OIDC (Auth0) code + PKCE + JWKS, identities, server-side sessions, avatars
  app.rs             wiring (+ the demo profile)
  web/               axum router, middleware, sessions, handlers, maud views
  web/views/highlight.rs   server-side syntax highlighting (syntect + two-face), CSS-variable themes
migrations/          001–012 unchanged from the Go schema; 013 adds tutorials
seeds/               taxonomy.json (extensions + prerequisite edges) · goals.json · resources.json
static/              app.css, app.js, htmx.min.js, logo.svg (embedded at compile time)
```

```mermaid
flowchart LR
  UI[maud + HTMX UI] --> H[axum handlers]
  H --> D[Domain services<br/>profile · goals · gaps · roadmap · assignments]
  H --> M[Mentor agent]
  M -->|typed tools| D
  M --> P{llm::Provider}
  P -->|ok| OA[OpenAI-compatible / Anthropic / Chain]
  P -->|error / none| FB[Deterministic intent fallback<br/>same tools]
  D --> PG[(PostgreSQL)]
```

Domain modules never import `web`. The LLM never sees SQL, and it never gets to choose a user ID: tools take that ID from the server-side session.

### Agent design

1. The prompt carries a factual context snapshot (profile, goal, gap counts, roadmap with `step_id`s) plus the tool schemas.
2. Each tool call is **strictly decoded** into a Rust struct (`#[serde(deny_unknown_fields)]`), validated, ownership-checked, and run against the same services the UI uses.
3. The loop is bounded by `AGENT_MAX_TOOL_CALLS` and a total time budget (`tokio::time::timeout`). After the limit, tools are withheld so the model has to answer.
4. `update_progress` may only mark a step `completed` if a passing evaluation exists.
5. Messages and `agent_runs` (mode, provider, model, tool calls, latency, trace) are persisted and shown.

| Tool | Effect |
|---|---|
| `analyze_skill_gaps` | read: deterministic gaps for the active goal |
| `generate_learning_path` | create roadmap if missing |
| `get_progress` | read: completion, next step, optionally all steps |
| `update_progress` | status transition (guarded; skip/block/reset need approval) |
| `evaluate_assignment` | rubric review of a submission |
| `replan_learning_path` | new roadmap version + change summary (needs approval) |
| `get_learning_resources` | curated, link-checked references for a step |

### Failure handling

| Failure | Behaviour |
|---|---|
| No provider configured | Mentor, evaluator, study guides and tutorials run in labelled fallback mode; all five capabilities still work |
| Provider fails while writing a tutorial | Each lesson is saved only after it validates; failed lessons are marked "not written" (never shown as done), two provider failures in a row stop the job, and "Retry missing lessons" resumes it |
| Timeout / 429 / 5xx | Bounded exponential backoff with jitter (honours `Retry-After`), then the next model or provider, then fallback |
| 401/403, 400 | No retry; classified message; an auth failure moves to the next provider in the chain |
| Provider rejects `response_format` | One retry without JSON mode |
| Invalid / empty model output, bad evaluation JSON | Rejected by validation → heuristic evaluation or fallback reply |
| Failure after tools already ran | Tools are **not** re-run; their results are reported in the fallback reply |
| Malformed tool arguments / unknown tool | Error returned to the model as a tool result; shown in the trace |
| Database down | `/healthz` returns 503 `degraded`; handlers return a safe 500 message, details only in logs |

## Testing

```bash
docker compose up -d db
cargo test                         # DB tests skip if Postgres is unreachable
REQUIRE_DB=1 cargo test            # fail instead of skip (PowerShell: $env:REQUIRE_DB='1')
cargo clippy --all-targets -- -D warnings
cargo fmt --check
cargo run --bin agenteval          # scorecard; `-- --md docs/AGENT_EVAL.md` writes Markdown
```

Each DB test creates and drops its own database (`testdb::provision`). Current suite: 73 unit tests, 21 integration tests (stores, HTTP, LLM adapters, tutorials) and the 19-scenario eval suite. Coverage includes:

- graph validation (duplicates, unknown parents, cycles), topological order, gap classification and coverage, replanning carry-over, the transition table
- the OpenAI and Anthropic adapters against in-process axum servers (retry, classification, fallback models, timeout, no key leakage), the cross-provider chain
- evaluation validation and pass-rule override, strict tool argument decoding, the completion guard, approvals (single use, owner-scoped), every fallback path
- session store (keyed hashes, revocation, single-use login flows, race-safe identity linking), PKCE test vector, trusted-proxy handling, production config validation, encrypted provider keys
- a full HTTP journey through the router (every page has the CSP and no inline styles), CSRF rejection, foreign IDs (404), forged and revoked cookies, the SSE stream

## Known limitations

- The live deployment (Docker behind an nginx TLS proxy) runs this Rust image; Auth0 sign-in, sign-out, the demo account, admin rights and the Gravatar avatar were verified there by hand.
- The Auth0 flow is covered by unit tests (PKCE, state binding, return-path sanitising, identity linking) and a manual live check, but not by an automated end-to-end test against a fake identity provider.
- The AI provider chain is global and admin-managed; per-user model choice is not offered. Rotating `SETTINGS_ENCRYPTION_KEY` (or `SESSION_SECRET` when it is the fallback) makes stored API keys unreadable.
- Evaluations never run code. The heuristic looks for rubric evidence keywords; the LLM review judges only the text.
- Prerequisite edges, goal templates and Learning Library links are curated by hand and partial.
- The rate limiter is in-memory, per instance. SQL is checked at runtime, not at compile time (no `sqlx` offline cache).
- The mentor streams progress steps, not answer tokens: the final reply is validated as a whole before it is shown.

## Submission

- Stack: **Rust** (Rust 1.95, axum 0.8, sqlx 0.8, maud, HTMX 2, PostgreSQL 17, reqwest + jsonwebtoken + Auth0)
- Repository: [DeepLinkCode/Skill-Pilot-AI-Rust](https://github.com/DeepLinkCode/Skill-Pilot-AI-Rust)
- Demo video: *to be added by the author*
- Original Go implementation (not part of this submission): [DeepLinkCode/Skill-Pilot-AI-GO](https://github.com/DeepLinkCode/Skill-Pilot-AI-GO)
- Live deployment (Rust): <https://skill-pilot-ai.automate-ai.tech/>
- Decision log: [.worklog/README.md](.worklog/README.md)
- Agent configuration: [AGENTS.md](AGENTS.md), [CLAUDE.md](CLAUDE.md), [.claude/](.claude/)
- Agent session logs (scrubbed): [.agent-logs](.agent-logs/)
- Agent evaluation scorecard: [docs/AGENT_EVAL.md](docs/AGENT_EVAL.md) · demo script: [docs/DEMO.md](docs/DEMO.md)
