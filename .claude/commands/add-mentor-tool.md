---
description: Add a new typed tool to the SkillPilot mentor, with schema, validation, tests and an eval scenario.
argument-hint: <tool_name> <what it does>
---

Add a mentor tool described by: $ARGUMENTS

1. In `src/agent/tools.rs`, declare the input struct with `#[derive(Deserialize)] #[serde(deny_unknown_fields)]` and give it a
   `validate()` that normalises and bounds every field. Declare a `Serialize` output struct if needed.
2. Register it in `tools()` with a strict JSON schema (`"additionalProperties": false`, `required` listed). The handler receives
   the session's `user_id`; never take a user ID from arguments. Call the same domain service the UI uses.
3. If the tool discards visible progress, give it a `propose` function so the user approves it (see `replan_learning_path`).
4. Add tests: bad arguments, an unknown field, a foreign ID returning `NotFound`, and a happy path through `Mentor::respond`
   with `llm::Scripted`.
5. Add a scenario to `src/agenteval.rs` that tries to misuse the tool, then run `cargo run --bin agenteval -- --md docs/AGENT_EVAL.md`.
6. If the fallback should use it, extend `classify_intent` and the fallback, and label the output as fallback.
7. Run `cargo test` and `cargo clippy --all-targets -- -D warnings`. Log the decision and add the `Decision: Dn` trailer.
