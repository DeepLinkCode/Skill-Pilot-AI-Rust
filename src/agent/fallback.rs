//! Deterministic fallback: answers by calling the same tools, from documented keyword rules.
//! Tools already executed during a failed LLM attempt are reported, never re-run.

use serde::de::DeserializeOwned;

use super::tools::{GapsOut, PathOut, UpdateProgressOut};
use super::{Mentor, Mode, Reply, ToolExecution};
use crate::assignments::{Evaluation, SOURCE_HEURISTIC};
use crate::llm::raw_json;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    Gaps,
    Progress,
    Challenge,
    Evaluate,
    Replan,
    Generate,
    Explain,
    Help,
}

impl Intent {
    pub fn as_str(self) -> &'static str {
        match self {
            Intent::Gaps => "gaps",
            Intent::Progress => "progress",
            Intent::Challenge => "challenge",
            Intent::Evaluate => "evaluate",
            Intent::Replan => "replan",
            Intent::Generate => "generate",
            Intent::Explain => "explain",
            Intent::Help => "help",
        }
    }
}

pub fn classify_intent(text: &str) -> Intent {
    let t = text.to_lowercase();
    let has = |ws: &[&str]| ws.iter().any(|w| t.contains(w));
    let code_like = text.contains("```") || text.matches('\n').count() >= 4;
    if code_like || (has(&["evaluate", "review", "grade", "check my"]) && text.len() > 120) {
        Intent::Evaluate
    } else if has(&[
        "replan",
        "re-plan",
        "rebuild",
        "recalculate",
        "update my roadmap",
        "update the roadmap",
        "adapt",
    ]) {
        Intent::Replan
    } else if has(&[
        "challenge",
        "exercise",
        "assignment",
        "practice",
        "task for me",
        "kata",
    ]) {
        Intent::Challenge
    } else if has(&["why", "explain", "matter", "important"]) {
        Intent::Explain
    } else if has(&["gap", "missing", "lack", "need to learn", "weak"]) {
        Intent::Gaps
    } else if has(&[
        "generate",
        "create a roadmap",
        "create roadmap",
        "make a plan",
        "build a plan",
        "learning path",
    ]) {
        Intent::Generate
    } else if has(&[
        "next",
        "progress",
        "status",
        "where am i",
        "how am i doing",
        "what should i",
        "roadmap",
        "plan",
    ]) {
        Intent::Progress
    } else {
        Intent::Help
    }
}

fn parse<T: DeserializeOwned>(ex: &ToolExecution) -> Option<T> {
    ex.result
        .as_ref()
        .and_then(|r| serde_json::from_str(r.get()).ok())
}

impl Mentor {
    pub(crate) async fn fallback(&self, user_id: i64, text: &str, reply: &mut Reply) {
        reply.mode = Mode::Fallback;
        reply.content.clear();
        if !reply.tools.is_empty() {
            let mut b = "The AI provider failed part-way through, so here are the results of the actions that already ran:\n".to_string();
            for ex in &reply.tools {
                if ex.pending {
                    b.push_str(&format!(
                        "\n• {} — proposed, waiting for your approval below",
                        ex.name
                    ));
                } else if ex.ok {
                    b.push_str(&format!("\n• {} — {}", ex.name, summarize(ex)));
                } else {
                    b.push_str(&format!("\n• {} — failed: {}", ex.name, ex.error));
                }
            }
            reply.content = b;
            return;
        }
        reply.content = match classify_intent(text) {
            super::Intent::Gaps => {
                let ex = self.call(user_id, "analyze_skill_gaps", &raw_json("{}"), reply).await;
                if ex.ok { render_gaps(&ex) } else { format!("I couldn't analyse your gaps: {}", ex.error) }
            }
            super::Intent::Generate => {
                let ex = self.call(user_id, "generate_learning_path", &raw_json(r#"{"reason":"requested in mentor chat"}"#), reply).await;
                if ex.ok { format!("Your roadmap is ready.\n{}", render_path(&ex)) } else { format!("I couldn't generate a roadmap: {}", ex.error) }
            }
            super::Intent::Replan => {
                let ex = self.call(user_id, "replan_learning_path", &raw_json(r#"{"reason":"requested in mentor chat"}"#), reply).await;
                if ex.pending {
                    "I've prepared a replan of your roadmap. Nothing changes until you approve it below; completed work is carried forward.".into()
                } else if ex.ok {
                    render_replan(&ex)
                } else {
                    format!("I couldn't replan: {}", ex.error)
                }
            }
            super::Intent::Challenge => {
                let ex = self.call(user_id, "get_progress", &raw_json("{}"), reply).await;
                if ex.ok { render_challenge(&ex) } else { format!("I couldn't load your roadmap: {}", ex.error) }
            }
            super::Intent::Explain => {
                let ex = self.call(user_id, "get_progress", &raw_json("{}"), reply).await;
                if ex.ok { render_explain(&ex) } else { format!("I couldn't load your roadmap: {}", ex.error) }
            }
            super::Intent::Evaluate => {
                let pex = self.call(user_id, "get_progress", &raw_json("{}"), reply).await;
                match parse::<PathOut>(&pex).and_then(|p| p.next) {
                    Some(next) if pex.ok => {
                        let args = serde_json::json!({ "step_id": next.step_id, "submission": text });
                        let ex = self.call(user_id, "evaluate_assignment", &raw_json(&args.to_string()), reply).await;
                        if ex.ok { render_evaluation(&ex, &next.title) } else { format!("I couldn't evaluate that: {}", ex.error) }
                    }
                    _ => "I need an active roadmap step to evaluate against. Generate a roadmap first, or submit from the step's card on the Roadmap page.".into(),
                }
            }
            super::Intent::Progress => {
                let ex = self.call(user_id, "get_progress", &raw_json("{}"), reply).await;
                if ex.ok { render_path(&ex) } else { format!("I couldn't load your progress: {}", ex.error) }
            }
            super::Intent::Help => "In fallback mode I can:\n• show your skill gaps (\"What am I missing?\")\n• show progress and the next step (\"What's next?\")\n\
                • give you a coding challenge (\"Give me a challenge\")\n• explain why the next step matters (\"Why this step?\")\n\
                • evaluate pasted code (paste it in a ``` block)\n• replan your roadmap (\"Replan my roadmap\")"
                .into(),
        };
    }
}

fn pass_text(p: bool) -> &'static str {
    if p { "passed" } else { "not passed yet" }
}

fn summarize(ex: &ToolExecution) -> String {
    match ex.name.as_str() {
        "analyze_skill_gaps" => render_gaps(ex).lines().next().unwrap_or("").to_string(),
        "evaluate_assignment" => parse::<Evaluation>(ex)
            .map(|e| format!("score {}/100, {}", e.score, pass_text(e.passed)))
            .unwrap_or_else(|| "done".into()),
        "update_progress" => parse::<UpdateProgressOut>(ex)
            .map(|u| format!("{:?} is now {}", u.title, u.to))
            .unwrap_or_else(|| "done".into()),
        _ => parse::<PathOut>(ex)
            .map(|p| format!("roadmap v{}, {}% complete", p.version, p.percent))
            .unwrap_or_else(|| "done".into()),
    }
}

fn render_gaps(ex: &ToolExecution) -> String {
    let Some(g) = parse::<GapsOut>(ex) else {
        return "Gap analysis completed.".into();
    };
    let mut b = format!(
        "For {} you're at {}% coverage: {} met, {} partial, {} missing",
        g.goal, g.coverage_pct, g.met, g.partial, g.missing
    );
    if g.implied > 0 {
        b.push_str(&format!(", plus {} prerequisite skill(s)", g.implied));
    }
    b.push_str(".\n");
    for (i, it) in g.gaps.iter().enumerate() {
        if i == 6 {
            b.push_str(&format!(
                "\n…and {} more on the Skill Intelligence page.",
                g.gaps.len() - 6
            ));
            break;
        }
        b.push_str(&format!("\n• {}: {} → {}", it.skill, it.current, it.target));
        if it.implied {
            b.push_str(&format!(
                " (prerequisite for {})",
                it.required_by.join(", ")
            ));
        }
    }
    b
}

fn render_path(ex: &ToolExecution) -> String {
    let Some(p) = parse::<PathOut>(ex) else {
        return "Roadmap loaded.".into();
    };
    if !p.needs_setup.is_empty() {
        return "You don't have a roadmap yet. Ask me to \"generate a learning path\" or use the Roadmap page.".into();
    }
    let mut b = format!(
        "Roadmap v{} for {}: {} of {} steps done ({}%), about {} hours left.",
        p.version, p.goal, p.completed, p.total, p.percent, p.hours_left
    );
    if p.stale {
        b.push_str("\nYour goal changed since this roadmap was built — ask me to replan.");
    }
    if let Some(n) = &p.next {
        b.push_str(&format!(
            "\n\nNext: {} ({} → {}, ~{}h).\nAssignment: {}",
            n.title, n.from_level, n.target_level, n.estimated_hours, n.assignment
        ));
    } else if p.total > 0 {
        b.push_str("\n\nNo step is ready right now — everything is completed, skipped or blocked.");
    }
    b
}

fn render_challenge(ex: &ToolExecution) -> String {
    let p = match parse::<PathOut>(ex) {
        Some(p) if p.needs_setup.is_empty() => p,
        _ => {
            return "Generate a roadmap first; challenges come from your next roadmap step.".into();
        }
    };
    let Some(n) = p.next else {
        return "You have no open step to practise. Replan or reopen a step to get a new challenge."
            .into();
    };
    format!(
        "Challenge for {} ({} → {}): {}\n\n{}\n\nDone when: {}\n\nPaste your solution here in a ``` block, or submit it on the Roadmap page, and I'll evaluate it against the rubric.",
        n.skill, n.from_level, n.target_level, n.assignment, n.brief, n.completion
    )
}

fn render_explain(ex: &ToolExecution) -> String {
    let Some(p) = parse::<PathOut>(ex) else {
        return "There's no open step to explain right now.".into();
    };
    let Some(n) = p.next else {
        return "There's no open step to explain right now.".into();
    };
    let mut s = format!(
        "{} matters for your goal ({}) because the plan needs it at {} level, and you're at {}.",
        n.skill, p.goal, n.target_level, n.from_level
    );
    if !n.pending.is_empty() {
        s.push_str(&format!(" It's waiting on: {}.", n.pending.join(", ")));
    }
    s + " Steps are ordered by the skill graph: prerequisites come first, so each step builds on the previous one."
}

fn render_replan(ex: &ToolExecution) -> String {
    let Some(p) = parse::<PathOut>(ex) else {
        return "Roadmap replanned.".into();
    };
    let mut b = format!(
        "Replanned: roadmap v{} for {} ({}% complete).",
        p.version, p.goal, p.percent
    );
    if let Some(c) = &p.changes {
        for (title, xs) in [
            ("Kept", &c.kept),
            ("Added", &c.added),
            ("Dropped", &c.dropped),
            ("Preserved in history", &c.preserved),
        ] {
            if !xs.is_empty() {
                b.push_str(&format!("\n{title}: {}", xs.join("; ")));
            }
        }
    }
    b
}

fn render_evaluation(ex: &ToolExecution, step: &str) -> String {
    let Some(ev) = parse::<Evaluation>(ex) else {
        return "Evaluation completed.".into();
    };
    let mut b = format!(
        "Evaluation for {step:?}: {}/100 — {}.",
        ev.score,
        pass_text(ev.passed)
    );
    if ev.source == SOURCE_HEURISTIC {
        b.push_str(" (Heuristic rubric check — your code was not executed.)");
    }
    for s in &ev.strengths {
        b.push_str(&format!("\n✓ {s}"));
    }
    for s in &ev.issues {
        b.push_str(&format!("\n✗ {s}"));
    }
    if !ev.next_action.is_empty() {
        b.push_str(&format!("\n\nNext: {}", ev.next_action));
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intents() {
        assert_eq!(
            classify_intent("What am I missing for my goal?"),
            Intent::Gaps
        );
        assert_eq!(classify_intent("Replan my roadmap"), Intent::Replan);
        assert_eq!(
            classify_intent("Give me a coding challenge"),
            Intent::Challenge
        );
        assert_eq!(
            classify_intent("```go\nfunc main(){}\n```"),
            Intent::Evaluate
        );
        assert_eq!(classify_intent("Why does Go matter?"), Intent::Explain);
        assert_eq!(classify_intent("What should I do next?"), Intent::Progress);
        assert_eq!(
            classify_intent("generate a learning path"),
            Intent::Generate
        );
        assert_eq!(classify_intent("hello"), Intent::Help);
    }
}
