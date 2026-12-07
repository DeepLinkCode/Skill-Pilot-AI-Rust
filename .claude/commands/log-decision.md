---
description: Record a material decision in the hackathon worklog and prepare the commit trailer.
argument-hint: <decision title>
---

Record the decision "$ARGUMENTS" in `.worklog/README.md`.

- Use the next free ID (`Dn`, sequential; never reuse or renumber) and place it before "## Anything else".
- Use the compact format: a `When / area / context` bullet, then an `Options / choice / why / agent` bullet. Name 2–3 real
  options, the choice and its trade-off, and what the agent (not the human) contributed.
- Keep the file under 200 lines. No names, emails, paths or account IDs.
- Add `Decision: Dn` to the commit that implements it, then run `scripts/verify-worklog.ps1`.
