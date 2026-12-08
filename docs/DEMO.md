# Three-minute demo script

A timed run-through that shows all five capabilities, then how the agent behaves when the LLM fails. Every step uses real data and real tools; nothing is pre-recorded or mocked in the UI.

**Before recording** (2 minutes):

- Check `/healthz` → `{"database":"ok","status":"ok"}`.
- Sign in with the demo account (or *Open the demo profile* locally), then *Settings → Reset demo profile* for a clean state.
- *Settings → Failure lab → Off*. Browser at 100% zoom, a window about 1440 px wide, notifications muted.

| Time | Show | Say (one line) |
|---|---|---|
| **0:00–0:20** | *My Skills*: paste `6 years of Go and PostgreSQL; 2 years of React` into *Import* → *Detect skills*. | "Skill DNA: self-reported levels, and an import that matches the skill graph in Rust, with evidence and no AI. Nothing is saved until I confirm." |
| **0:20–0:45** | *Skill Intelligence*: radar and coverage. Raise **Go Web Services** to *Expert*; coverage and the radar update. | "Gap analysis is deterministic Rust over the official taxonomy plus curated prerequisites. Edits recalculate instantly." |
| **0:45–1:10** | *Learning Roadmap* → *Generate*. Open step 1 (objectives, hours, rubric) and the *Waiting for* labels. Click *Calendar (.ics)*. | "A dependency-ordered path. Prerequisites gate the order and every milestone has a rubric assignment." |
| **1:10–1:35** | *AI Mentor*: "Give me a coding challenge for my next step". Point at the live progress lines, then the **Timeline**. | "One bounded tool-calling agent; you see its real steps as they stream, then a timeline of every model call and tool." |
| **1:35–1:45** | *Learning Library*: milestone 1 → *Build the tutorial*. Lessons appear while later ones are still being written; open lesson 1 (code is syntax-highlighted on the server), answer the quiz, *Mark lesson complete*. | "A full tutorial per milestone, researched only from vetted references and checked for structure and copying before anything is shown." |
| **1:45–2:05** | Paste a solution in a ``` block, then "Mark it complete". | "The app, not the model, decides the pass mark, and completion needs a passing evaluation." |
| **2:05–2:25** | "Replan my roadmap" → **Needs your approval** → *Approve* → v2 with kept / added / dropped. | "Destructive changes are proposals I approve; replanning carries finished work forward." |
| **2:25–2:50** | *Settings → Failure lab → Fails mid-loop* → ask "What am I missing?" again. Show **Fallback**, the notice, and the red span. | "When the LLM fails after a tool ran, it keeps what ran, never re-runs it, and answers deterministically." |
| **2:50–3:00** | GitHub: CI run summary with the agent scorecard, then `docs/AGENT_EVAL.md`. | "clippy-clean Rust, a PostgreSQL-backed test suite, and 19 adversarial agent scenarios that run with no API key." |

**If something goes wrong live:** the app keeps working with no LLM at all. Switch the Failure lab to *Provider down* and every flow above still runs, clearly labelled as fallback.

## Pre-submission checklist

- [ ] `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `REQUIRE_DB=1 cargo test` pass; CI on `main` is green.
- [ ] `cargo run --bin agenteval -- --md docs/AGENT_EVAL.md` shows every scenario passing, and the file is committed.
- [ ] `scripts/verify-worklog.ps1` passes.
- [ ] `.agent-logs/` is scanned for paths, emails, IDs and secrets; `.env` is not tracked.
- [ ] The production URL (<https://skill-pilot-ai.automate-ai.tech/>) serves `/healthz` → `ok`; Auth0 login works there with the demo account.
- [ ] The README *Submission* section has the repository URL and the video link.
